//! Rate-limited VRChat chatbox output, discovered through OSCQuery.

use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, oneshot, watch};
use vrchat_osc::models::OscNode;
use vrchat_osc::rosc::{OscMessage, OscPacket, OscType};
use vrchat_osc::{ServiceType, VRChatOsc};

/// VRChat's chatbox text budget, counted in UTF-16 code units.
pub const MAX_CHARS: usize = 144;
pub const MAX_LINES: usize = 9;

/// VRChat publishes no number for its chatbox spam limiter; 1.5 s between
/// messages is what common chatbox tools use without triggering it.
pub const MIN_INTERVAL: Duration = Duration::from_millis(1500);

/// Sends chatbox text to VRChat. Only the latest text is kept, and messages
/// go out at most once per [`MIN_INTERVAL`]; text set in between replaces
/// anything not yet sent.
pub struct Chatbox {
	tx: Arc<watch::Sender<String>>,
	typing: watch::Sender<bool>,
	delayed: mpsc::UnboundedSender<Option<(Instant, Delayed)>>,
	requests: mpsc::UnboundedSender<Request>,
}

/// A value sent to a VRChat OSC address.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
	Bool(bool),
	Int(i32),
	Float(f32),
	Text(String),
}

/// OSC work for the task that owns the connection, answered on `reply`.
enum Request {
	Query(String, oneshot::Sender<Result<String, String>>),
	Send(String, Value, oneshot::Sender<Result<(), String>>),
}

/// Produces text at its due time, or `None` to send nothing.
pub type Delayed = Box<dyn FnOnce() -> Option<String> + Send>;

impl Chatbox {
	pub fn new() -> Self {
		let (tx, rx) = watch::channel(String::new());
		let tx = Arc::new(tx);
		let (typing, typing_rx) = watch::channel(false);
		let (delayed, delayed_rx) = mpsc::unbounded_channel();
		let (requests, requests_rx) = mpsc::unbounded_channel();
		let text = tx.clone();
		std::thread::spawn(move || {
			let runtime = tokio::runtime::Builder::new_current_thread()
				.enable_all()
				.build();
			match runtime {
				Ok(runtime) => runtime.block_on(run(rx, typing_rx, delayed_rx, requests_rx, text)),
				Err(e) => tracing::error!("failed to start OSC runtime: {e}"),
			}
		});
		Self {
			tx,
			typing,
			delayed,
			requests,
		}
	}

	/// VRChat's OSCQuery node at `path` (such as `/avatar/parameters`): one
	/// `path type = value` line per endpoint below it.
	pub async fn query(&self, path: &str) -> Result<String, String> {
		let (reply, answer) = oneshot::channel();
		self.requests
			.send(Request::Query(path.to_owned(), reply))
			.map_err(|_| "OSC is not running".to_owned())?;
		answer.await.map_err(|_| "OSC is not running".to_owned())?
	}

	/// Sends `value` to a VRChat OSC address. Avatar parameters get the type
	/// their OSCQuery entry declares, so `1` reaches a float parameter as `1.0`.
	pub async fn send(&self, address: &str, value: Value) -> Result<(), String> {
		let (reply, answer) = oneshot::channel();
		self.requests
			.send(Request::Send(address.to_owned(), value, reply))
			.map_err(|_| "OSC is not running".to_owned())?;
		answer.await.map_err(|_| "OSC is not running".to_owned())?
	}

	/// Sets the text `make` returns once `delay` has passed, in the order queued.
	pub fn set_after(&self, delay: Duration, make: Delayed) {
		let _ = self.delayed.send(Some((Instant::now() + delay, make)));
	}

	/// Drops pending caption updates immediately when a listening session ends.
	pub fn cancel_delayed(&self) {
		let _ = self.delayed.send(None);
	}

	/// Shows or hides VRChat's typing indicator; only changes are sent.
	pub fn set_typing(&self, typing: bool) {
		self.typing.send_if_modified(|current| {
			let changed = *current != typing;
			*current = typing;
			changed
		});
	}

	/// Queues new text. Unchanged text is not resent, so once speech stops the
	/// chatbox hides after VRChat's normal message timeout.
	pub fn set(&self, text: &str) {
		publish(&self.tx, text.to_owned());
	}
}

impl Default for Chatbox {
	fn default() -> Self {
		Self::new()
	}
}

fn publish(tx: &watch::Sender<String>, text: String) {
	tx.send_if_modified(|current| {
		let changed = *current != text;
		if changed {
			*current = text;
		}
		changed
	});
}

async fn run(
	rx: watch::Receiver<String>,
	typing: watch::Receiver<bool>,
	delayed: mpsc::UnboundedReceiver<Option<(Instant, Delayed)>>,
	requests: mpsc::UnboundedReceiver<Request>,
	text: Arc<watch::Sender<String>>,
) {
	let osc = match VRChatOsc::new(None).await {
		Ok(osc) => Arc::new(osc),
		Err(e) => return tracing::error!("failed to start OSC: {e}"),
	};
	let services = Arc::new(Mutex::new(BTreeMap::new()));
	let discovered = services.clone();
	osc.on_connect(move |service| {
		let (service, query) = match service {
			ServiceType::Osc(service) => (service, false),
			ServiceType::OscQuery(service) => (service, true),
			_ => return,
		};
		let addr = service.addr();
		if !service.name().starts_with("VRChat-Client-") || !local_address(addr.ip()) {
			return;
		}
		let mut services = discovered.lock().unwrap();
		let ports: &mut [Option<u16>; 2] = services
			.entry((service.name().to_owned(), addr.ip()))
			.or_default();
		ports[usize::from(query)] = Some(addr.port());
	})
	.await;
	let connection = Connection {
		osc: osc.clone(),
		services,
		selected: Mutex::new(None),
	};
	// Separate tasks, so the text rate limit never delays the indicator.
	tokio::join!(
		send_text(&connection, rx),
		send_typing(&connection, typing),
		send_delayed(delayed, &text),
		handle_requests(&connection, requests)
	);
	osc.shutdown().await;
}

// Binding an advertised address verifies it belongs to this machine, including
// VPN/secondary interfaces; never trust a LAN service name alone.
fn local_address(ip: IpAddr) -> bool {
	!ip.is_unspecified()
		&& !ip.is_multicast()
		&& (ip.is_loopback() || std::net::UdpSocket::bind((ip, 0)).is_ok())
}

type Services = BTreeMap<(String, IpAddr), [Option<u16>; 2]>;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Client {
	osc: SocketAddr,
	query: SocketAddr,
}

struct Connection {
	osc: Arc<VRChatOsc>,
	services: Arc<Mutex<Services>>,
	selected: Mutex<Option<Client>>,
}

fn clients(services: &Services) -> impl Iterator<Item = Client> + '_ {
	services.iter().filter_map(|((_, ip), ports)| {
		Some(Client {
			osc: SocketAddr::new(*ip, ports[0]?),
			query: SocketAddr::new(*ip, ports[1]?),
		})
	})
}

#[test]
fn only_complete_client_pairs_are_selected() {
	let ip = "127.0.0.1".parse().unwrap();
	let other_ip = "127.0.0.2".parse().unwrap();
	let mut services = Services::new();
	services.insert(("VRChat-Client-a".into(), ip), [Some(9000), None]);
	services.insert(("VRChat-Client-a".into(), other_ip), [None, Some(9001)]);
	assert!(clients(&services).next().is_none());
	services.insert(("VRChat-Client-b".into(), ip), [Some(9002), Some(9003)]);
	services.insert(("VRChat-Client-c".into(), ip), [Some(9004), Some(9005)]);
	let selected = clients(&services).next().unwrap();
	assert_eq!(selected.osc, SocketAddr::new(ip, 9002));
	assert_eq!(selected.query, SocketAddr::new(ip, 9003));
	assert!(local_address(ip));
	assert!(!local_address("0.0.0.0".parse().unwrap()));
	assert!(!local_address("224.0.0.1".parse().unwrap()));
	assert!(!local_address("192.0.2.1".parse().unwrap()));
}

impl Connection {
	async fn select(&self) -> Result<(Client, OscNode), String> {
		let selected = *self.selected.lock().unwrap();
		if let Some(client) = selected {
			if let Ok(node) = fetch_from(&self.osc, client, "/").await {
				return Ok((client, node));
			}
			let mut current = self.selected.lock().unwrap();
			if *current == selected {
				*current = None;
			}
		}
		let candidates: Vec<_> = clients(&self.services.lock().unwrap()).collect();
		let mut requests = tokio::task::JoinSet::new();
		for client in candidates {
			let osc = self.osc.clone();
			requests.spawn(async move {
				fetch_from(&osc, client, "/")
					.await
					.map(|node| (client, node))
			});
		}
		let mut error = "Local VRChat was not found".to_owned();
		while let Some(result) = requests.join_next().await {
			match result {
				Ok(Ok((client, node))) => {
					// Concurrent text/typing/query tasks keep the first healthy selection.
					let chosen = *self.selected.lock().unwrap().get_or_insert(client);
					if chosen == client {
						return Ok((client, node));
					}
					if let Ok(node) = fetch_from(&self.osc, chosen, "/").await {
						return Ok((chosen, node));
					}
					*self.selected.lock().unwrap() = Some(client);
					return Ok((client, node));
				}
				Ok(Err(failed)) => error = failed,
				Err(failed) => error = failed.to_string(),
			}
		}
		Err(error)
	}
	async fn query(&self, path: &str) -> Result<(Client, OscNode), String> {
		let (client, root) = self.select().await?;
		let node = if path == "/" {
			root
		} else {
			fetch_from(&self.osc, client, path).await?
		};
		Ok((client, node))
	}

	async fn send(&self, packet: OscPacket) -> Result<usize, String> {
		let Ok((client, _)) = self.select().await else {
			return Ok(0);
		};
		self.osc
			.send_to_addr(packet, client.osc)
			.await
			.map(|()| 1)
			.map_err(|error| error.to_string())
	}
}
#[test]
#[ignore = "binds private loopback sockets; never advertises mDNS services"]
fn a_stalled_query_cannot_hide_a_live_client_or_receive_its_writes() {
	use std::io::{Read, Write};
	use std::net::{TcpListener, UdpSocket};

	let stalled = TcpListener::bind("127.0.0.1:0").unwrap();
	let healthy = TcpListener::bind("127.0.0.1:0").unwrap();
	let dead = TcpListener::bind("127.0.0.1:0").unwrap();
	let dead_addr = dead.local_addr().unwrap();
	drop(dead);
	let selected_osc = UdpSocket::bind("127.0.0.1:0").unwrap();
	let other_osc = UdpSocket::bind("127.0.0.1:0").unwrap();
	selected_osc
		.set_read_timeout(Some(Duration::from_secs(1)))
		.unwrap();
	other_osc
		.set_read_timeout(Some(Duration::from_millis(50)))
		.unwrap();
	let healthy_addr = healthy.local_addr().unwrap();
	let server = std::thread::spawn(move || {
		for _ in 0..4 {
			let (mut stream, _) = healthy.accept().unwrap();
			stream
				.set_read_timeout(Some(Duration::from_secs(2)))
				.unwrap();
			let mut request = Vec::new();
			while !request.ends_with(b"\r\n\r\n") {
				let mut byte = [0];
				stream.read_exact(&mut byte).unwrap();
				request.push(byte[0]);
			}
			let body = r#"{"FULL_PATH":"/avatar/parameters/Test","TYPE":"f"}"#;
			write!(
				stream,
				"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
				body.len()
			)
			.unwrap();
		}
	});
	tokio::runtime::Builder::new_current_thread()
		.enable_all()
		.build()
		.unwrap()
		.block_on(async {
			let osc = Arc::new(
				VRChatOsc::new(Some("127.0.0.1".parse().unwrap()))
					.await
					.unwrap(),
			);
			let services = [
				(
					"a-stalled",
					stalled.local_addr().unwrap(),
					other_osc.local_addr().unwrap(),
				),
				("b-dead", dead_addr, other_osc.local_addr().unwrap()),
				("c-live", healthy_addr, selected_osc.local_addr().unwrap()),
			]
			.into_iter()
			.map(|(name, query, output)| {
				(
					(name.to_owned(), query.ip()),
					[Some(output.port()), Some(query.port())],
				)
			})
			.collect();
			let connection = Connection {
				osc: osc.clone(),
				services: Arc::new(Mutex::new(services)),
				selected: Mutex::new(None),
			};
			let (selected, _) = tokio::time::timeout(Duration::from_secs(1), connection.select())
				.await
				.unwrap()
				.unwrap();
			assert_eq!(selected.query, healthy_addr);
			tokio::time::timeout(
				Duration::from_secs(1),
				send_value(
					&connection,
					"/avatar/parameters/Test",
					Value::Text("0.5".into()),
				),
			)
			.await
			.unwrap()
			.unwrap();
			connection
				.send(OscPacket::Message(OscMessage {
					addr: "/chatbox/typing".into(),
					args: vec![OscType::Bool(true)],
				}))
				.await
				.unwrap();
			let mut bytes = [0; 1024];
			let count = selected_osc.recv(&mut bytes).unwrap();
			let (_, packet) = vrchat_osc::rosc::decoder::decode_udp(&bytes[..count]).unwrap();
			assert_eq!(
				packet,
				OscPacket::Message(OscMessage {
					addr: "/avatar/parameters/Test".into(),
					args: vec![OscType::Float(0.5)]
				})
			);
			assert!(selected_osc.recv(&mut bytes).is_ok());
			assert!(other_osc.recv(&mut bytes).is_err());
			let error = tokio::time::timeout(
				Duration::from_secs(6),
				fetch_from(
					&osc,
					Client {
						osc: other_osc.local_addr().unwrap(),
						query: stalled.local_addr().unwrap(),
					},
					"/",
				),
			)
			.await
			.unwrap()
			.unwrap_err();
			assert!(error.contains("in time"));
			osc.shutdown().await;
		});
	server.join().unwrap();
}

/// Endpoint lines returned by one query, so a large avatar stays readable.
const MAX_ENDPOINTS: usize = 200;

/// Ends when the `Chatbox` is dropped.
async fn handle_requests(osc: &Connection, mut rx: mpsc::UnboundedReceiver<Request>) {
	while let Some(request) = rx.recv().await {
		match request {
			Request::Query(path, reply) => {
				let _ = reply.send(fetch_node(osc, &path).await.map(|node| {
					let mut lines = Vec::new();
					endpoints(&node, &mut lines);
					if lines.len() > MAX_ENDPOINTS {
						let more = lines.len() - MAX_ENDPOINTS;
						lines.truncate(MAX_ENDPOINTS);
						lines.push(format!("… and {more} more; query a narrower path"));
					}
					if lines.is_empty() {
						"No values at this path".to_owned()
					} else {
						lines.join("\n")
					}
				}));
			}
			Request::Send(address, value, reply) => {
				let _ = reply.send(send_value(osc, &address, value).await);
			}
		}
	}
}

async fn fetch_node(osc: &Connection, path: &str) -> Result<OscNode, String> {
	osc.query(path).await.map(|(_, node)| node)
}

async fn fetch_from(osc: &VRChatOsc, client: Client, path: &str) -> Result<OscNode, String> {
	tokio::time::timeout(
		Duration::from_secs(5),
		osc.get_parameter_from_addr(path, client.query),
	)
	.await
	.map_err(|_| "VRChat did not answer over OSCQuery in time".to_owned())?
	.map_err(|error| format!("VRChat has no OSCQuery node at {path}: {error}"))
}

/// `path type = value` for every endpoint under `node`, sorted by path.
fn endpoints(node: &OscNode, lines: &mut Vec<String>) {
	if node.osc_type.is_some() || node.value.is_some() {
		let tag = |value: serde_json::Value| value.as_str().map(str::to_owned).unwrap_or_default();
		let osc_type = node
			.osc_type
			.as_ref()
			.and_then(|t| serde_json::to_value(t).ok())
			.map(tag);
		let value = node
			.value
			.as_ref()
			.and_then(|v| serde_json::to_string(v).ok());
		lines.push(format!(
			"{} {} = {}",
			node.full_path,
			osc_type.unwrap_or_default(),
			value.unwrap_or_else(|| "?".into())
		));
	}
	let mut children: Vec<_> = node.contents.values().collect();
	children.sort_by(|a, b| a.full_path.cmp(&b.full_path));
	for child in children {
		endpoints(child, lines);
	}
}

async fn send_value(osc: &Connection, address: &str, value: Value) -> Result<(), String> {
	if !address.starts_with('/') {
		return Err("OSC addresses start with /".to_owned());
	}
	let avatar = address.starts_with("/avatar/parameters/");
	let (client, node) = osc.query(if avatar { address } else { "/" }).await?;
	let declared = if avatar {
		node.osc_type
			.as_ref()
			.and_then(|t| serde_json::to_value(t).ok())
	} else {
		None
	};
	let arg = typed(value, declared.as_ref().and_then(|t| t.as_str()))?;
	let message = OscMessage {
		addr: address.to_owned(),
		args: vec![arg],
	};
	osc.osc
		.send_to_addr(OscPacket::Message(message), client.osc)
		.await
		.map_err(|error| format!("Could not send: {error}"))
}

/// `value` as the OSC argument a declared type tag (`T`/`F`, `i`, `f`, `s`) expects.
fn typed(value: Value, declared: Option<&str>) -> Result<OscType, String> {
	// Models often send "false" or "0.5" as text; read it as the declared type wants.
	let number = |value: &Value| match value {
		Value::Bool(b) => Some(f32::from(u8::from(*b))),
		Value::Int(i) => Some(*i as f32),
		Value::Float(f) => Some(*f),
		Value::Text(text) => match text.trim().to_ascii_lowercase().as_str() {
			"true" | "on" | "yes" => Some(1.0),
			"false" | "off" | "no" => Some(0.0),
			number => number.parse().ok(),
		},
	};
	Ok(match declared {
		Some("T" | "F") => OscType::Bool(match value {
			Value::Bool(b) => b,
			ref other => number(other).ok_or("This parameter takes true or false")? != 0.0,
		}),
		Some("i") => OscType::Int(
			number(&value)
				.ok_or("This parameter takes a number")?
				.round() as i32,
		),
		Some("f") => OscType::Float(number(&value).ok_or("This parameter takes a number")?),
		_ => match value {
			Value::Bool(b) => OscType::Bool(b),
			Value::Int(i) => OscType::Int(i),
			Value::Float(f) => OscType::Float(f),
			Value::Text(s) => OscType::String(s),
		},
	})
}

#[test]
fn coerces_values_to_the_declared_parameter_type() {
	assert_eq!(typed(Value::Int(1), Some("f")), Ok(OscType::Float(1.0)));
	assert_eq!(
		typed(Value::Text("false".into()), Some("T")),
		Ok(OscType::Bool(false))
	);
	assert_eq!(
		typed(Value::Text(" On ".into()), Some("T")),
		Ok(OscType::Bool(true))
	);
	assert_eq!(
		typed(Value::Text("0.5".into()), Some("f")),
		Ok(OscType::Float(0.5))
	);
	assert_eq!(
		typed(Value::Text("2".into()), Some("i")),
		Ok(OscType::Int(2))
	);
	assert_eq!(typed(Value::Float(2.6), Some("i")), Ok(OscType::Int(3)));
	assert_eq!(typed(Value::Int(0), Some("T")), Ok(OscType::Bool(false)));
	assert_eq!(typed(Value::Bool(true), Some("F")), Ok(OscType::Bool(true)));
	assert!(typed(Value::Text("x".into()), Some("f")).is_err());
	assert_eq!(
		typed(Value::Text("hi".into()), None),
		Ok(OscType::String("hi".into()))
	);
}

/// Ends when the `Chatbox` is dropped.
async fn send_delayed(
	mut rx: mpsc::UnboundedReceiver<Option<(Instant, Delayed)>>,
	tx: &watch::Sender<String>,
) {
	let mut pending: VecDeque<(Instant, Delayed)> = VecDeque::new();
	let mut open = true;
	while open || !pending.is_empty() {
		tokio::select! {
			update = rx.recv(), if open => match update {
				Some(Some(update)) => pending.push_back(update),
				Some(None) => pending.clear(),
				None => open = false,
			},
			() = async {
				if let Some((at, _)) = pending.front() {
					tokio::time::sleep_until((*at).into()).await;
				} else {
					std::future::pending::<()>().await;
				}
			} => {
				if let Some((_, make)) = pending.pop_front()
					&& let Some(text) = make() {
					publish(tx, text);
				}
			}
		}
	}
}

#[test]
fn a_reply_queued_with_playback_follows_pending_user_text() {
	let (tx, text) = watch::channel(String::new());
	let (delayed, rx) = mpsc::unbounded_channel::<Option<(Instant, Delayed)>>();
	let now = Instant::now();
	// The earlier speech is still waiting when the answer becomes available.
	delayed
		.send(Some((
			now + Duration::from_millis(10),
			Box::new(|| Some("My earlier question.".into())),
		)))
		.unwrap();
	delayed
		.send(Some((now, Box::new(|| Some("Jarvis: The answer.".into())))))
		.unwrap();
	drop(delayed);
	tokio::runtime::Builder::new_current_thread()
		.enable_time()
		.build()
		.unwrap()
		.block_on(send_delayed(rx, &tx));
	assert_eq!(*text.borrow(), "Jarvis: The answer.");
}

#[test]
fn cancelling_delays_does_not_hold_up_new_captions() {
	let (updates, rx) = mpsc::unbounded_channel();
	let (tx, text) = watch::channel(String::new());
	updates
		.send(Some((
			Instant::now() + Duration::from_secs(60),
			Box::new(|| -> Option<String> { panic!("cancelled caption ran") }) as Delayed,
		)))
		.unwrap();
	updates.send(None).unwrap();
	updates
		.send(Some((
			Instant::now(),
			Box::new(|| Some("new".into())) as Delayed,
		)))
		.unwrap();
	drop(updates);
	tokio::runtime::Builder::new_current_thread()
		.enable_time()
		.build()
		.unwrap()
		.block_on(async {
			tokio::time::timeout(Duration::from_secs(1), send_delayed(rx, &tx))
				.await
				.unwrap();
		});
	assert_eq!(*text.borrow(), "new");
}

/// Ends when the `Chatbox` is dropped.
async fn send_typing(osc: &Connection, mut rx: watch::Receiver<bool>) {
	// Like text, an indicator that reached no client yet is retried briefly.
	let mut retries = 0;
	while rx.changed().await.is_ok() {
		let message = OscMessage {
			addr: "/chatbox/typing".into(),
			args: vec![OscType::Bool(*rx.borrow_and_update())],
		};
		match osc.send(OscPacket::Message(message)).await {
			Ok(0) if retries < 5 => {
				retries += 1;
				rx.mark_changed();
				tokio::time::sleep(Duration::from_millis(500)).await;
			}
			Ok(_) => retries = 0,
			Err(e) => tracing::warn!("typing indicator send failed: {e}"),
		}
	}
}

/// How long a page stays up before the next: about reading speed, never below the rate limit.
fn reading_time(page: &str) -> Duration {
	MIN_INTERVAL.max(Duration::from_millis(60) * page.encode_utf16().count() as u32)
}

async fn send_text(osc: &Connection, mut rx: watch::Receiver<String>) {
	// Resends of text that reached no client, so a sentence spoken before
	// discovery finishes isn't lost, without stale text appearing much later.
	let mut retries = 0;
	let mut pager = Pager::default();
	// Ends when the `Chatbox` is dropped.
	loop {
		if !pager.more() {
			if rx.changed().await.is_err() {
				return;
			}
			pager.update(&rx.borrow_and_update());
		}
		let Some(page) = pager.next_page() else {
			continue;
		};
		let message = OscMessage {
			addr: "/chatbox/input".into(),
			// Send immediately, without the notification sound.
			args: vec![
				OscType::String(page.clone()),
				OscType::Bool(true),
				OscType::Bool(false),
			],
		};
		match osc.send(OscPacket::Message(message)).await {
			Ok(0) if retries < 5 => {
				tracing::debug!("no VRChat client found yet");
				retries += 1;
				pager.retry();
			}
			Ok(_) => retries = 0,
			Err(e) => tracing::warn!("chatbox send failed: {e}"),
		}
		tokio::time::sleep(MIN_INTERVAL).await;
		// Later pages wait until this one could be read, unless new text arrives first.
		if pager.more() {
			tokio::select! {
				() = tokio::time::sleep(reading_time(&page).saturating_sub(MIN_INTERVAL)) => {}
				changed = rx.changed() => {
					if changed.is_err() {
						return;
					}
					// changed() marks the value seen, so has_changed() below would miss it.
					pager.update(&rx.borrow_and_update());
				}
			}
		}
		if rx.has_changed().unwrap_or(false) {
			pager.update(&rx.borrow_and_update());
		}
	}
}

/// Splits text into chatbox-sized pages at spaces, keeping explicit line breaks.
pub fn pages(text: &str) -> Vec<String> {
	let text = text.replace("\r\n", "\n").replace('\r', "\n");
	let fits = |page: &str| {
		page.encode_utf16().count() <= MAX_CHARS && page.matches('\n').count() < MAX_LINES
	};
	let mut pages = Vec::new();
	let mut page = String::new();
	for word in text.split(' ').filter(|word| !word.is_empty()) {
		let joined = if page.is_empty() {
			word.to_owned()
		} else {
			format!("{page} {word}")
		};
		if fits(&joined) {
			page = joined;
			continue;
		}
		if !page.is_empty() {
			pages.push(std::mem::take(&mut page));
		}
		// A word too long for one page is split wherever the limits fall.
		for c in word.chars() {
			let mut grown = page.clone();
			grown.push(c);
			if !fits(&grown) {
				pages.push(std::mem::take(&mut page));
			}
			page.push(c);
		}
	}
	if !page.is_empty() {
		pages.push(page);
	}
	pages
}

/// Which page of the current text goes out next. Text that extends the previous
/// text continues where paging was; anything else starts over.
#[derive(Default)]
struct Pager {
	text: String,
	pages: Vec<String>,
	next: usize,
	sent: Option<String>,
}

impl Pager {
	fn update(&mut self, text: &str) {
		let extends = !self.text.is_empty() && text.starts_with(&self.text);
		self.pages = pages(text);
		if !extends {
			self.next = 0;
		} else if self.next > 0 && self.pages.get(self.next - 1) != self.sent.as_ref() {
			// The page last shown grew; show it again with its new words.
			self.next -= 1;
		}
		self.next = self.next.min(self.pages.len());
		text.clone_into(&mut self.text);
	}

	fn more(&self) -> bool {
		self.next < self.pages.len()
	}

	fn next_page(&mut self) -> Option<String> {
		let page = self.pages.get(self.next)?.clone();
		self.next += 1;
		self.sent = Some(page.clone());
		Some(page)
	}

	/// The last page reached no client; send it again.
	fn retry(&mut self) {
		self.next = self.next.saturating_sub(1);
	}
}

#[test]
fn pages_cover_every_word_within_limits() {
	let text = (1..=60)
		.map(|i| format!("word{i}"))
		.collect::<Vec<_>>()
		.join(" ");
	let split = pages(&text);
	assert!(split.len() > 1);
	assert!(split.iter().all(|p| p.encode_utf16().count() <= MAX_CHARS));
	assert_eq!(split.join(" "), text);
	assert_eq!(pages("short"), ["short"]);
	let long = "x".repeat(300);
	assert_eq!(pages(&long).concat(), long);
	assert!(pages(&long).iter().all(|p| p.len() <= MAX_CHARS));
	let lines = (0..12)
		.map(|i| i.to_string())
		.collect::<Vec<_>>()
		.join("\n");
	let paged = pages(&lines);
	assert_eq!(paged.len(), 2);
	assert!(paged.iter().all(|p| p.lines().count() <= MAX_LINES));
}

#[test]
fn pager_continues_extended_text_and_restarts_new_text() {
	let mut pager = Pager::default();
	let first = "a ".repeat(100);
	pager.update(&first);
	let shown = [pager.next_page().unwrap(), pager.next_page().unwrap()];
	assert!(!pager.more());
	// More words: the partly filled last page is shown again, grown.
	let longer = first.clone() + "b c";
	pager.update(&longer);
	assert_eq!(pager.next_page().unwrap(), shown[1].clone() + " b c");
	assert!(!pager.more());
	pager.update("different");
	assert_eq!(pager.next_page().unwrap(), "different");
	pager.retry();
	assert_eq!(pager.next_page().unwrap(), "different");
}

/// Keeps the newest text within the character and explicit-line limits.
/// Shared with the preview so it displays the same text as the OSC sender.
pub fn fit(text: &str) -> String {
	let text = text.replace("\r\n", "\n").replace('\r', "\n");
	let (mut start, mut units, mut lines) = (text.len(), 0, 1);
	for (index, c) in text.char_indices().rev() {
		units += c.len_utf16();
		if c == '\n' {
			lines += 1;
		}
		if units > MAX_CHARS || lines > MAX_LINES {
			break;
		}
		start = index;
	}
	text[start..].to_owned()
}

#[test]
fn fit_keeps_tail() {
	assert_eq!(fit("abc"), "abc");
	let long = "a".repeat(200) + "end";
	let out = fit(&long);
	assert_eq!(out.chars().count(), MAX_CHARS);
	assert!(out.ends_with("end"));
	assert_eq!(fit(&"👋".repeat(80)), "👋".repeat(72));
	assert_eq!(fit(&("👋".repeat(72) + "z")), "👋".repeat(71) + "z");
	assert_eq!(fit("one\r\ntwo\rthree"), "one\ntwo\nthree");
	let lines = (0..12)
		.map(|i| i.to_string())
		.collect::<Vec<_>>()
		.join("\n");
	assert_eq!(fit(&lines), "3\n4\n5\n6\n7\n8\n9\n10\n11");
}

#[test]
fn type_tags_serialize_as_letters() {
	use vrchat_osc::models::{OscType as Tag, OscTypeTag};
	for (tag, letter) in [
		(Tag::Float32, "f"),
		(Tag::Int32, "i"),
		(Tag::True, "T"),
		(Tag::OscString, "s"),
	] {
		assert_eq!(
			serde_json::to_value(OscTypeTag::new(vec![tag])).unwrap(),
			letter
		);
	}
}

#[test]
#[ignore = "needs a running VRChat; only reads over OSCQuery"]
fn lists_avatar_parameters() {
	let chatbox = Chatbox::new();
	let runtime = tokio::runtime::Builder::new_current_thread()
		.enable_all()
		.build()
		.unwrap();
	let mut listing = Err(String::new());
	for _ in 0..20 {
		std::thread::sleep(Duration::from_millis(500));
		listing = runtime.block_on(chatbox.query("/avatar/parameters"));
		if listing.is_ok() {
			break;
		}
	}
	let listing = listing.unwrap();
	println!(
		"{} lines; first: {:?}",
		listing.lines().count(),
		listing.lines().next()
	);
	assert!(listing.contains("/avatar/parameters/"), "{listing}");
}
