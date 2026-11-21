//! Driver names in the explicitly selected Dawn backend's high-performance order.

#[cfg(target_os = "linux")]
pub fn enumerate() -> anyhow::Result<Vec<(u32, String)>> {
	use anyhow::Context as _;
	use ash::vk;
	// SAFETY: the loader is kept alive until the instance is destroyed below.
	let entry = unsafe { ash::Entry::load() }.context("Could not load Vulkan")?;
	let application = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_1);
	let info = vk::InstanceCreateInfo::default().application_info(&application);
	// SAFETY: all descriptor references remain valid for instance creation.
	let instance = unsafe { entry.create_instance(&info, None) }?;
	let result = (|| -> anyhow::Result<_> {
		// SAFETY: this is a live instance; querying names creates no device or compute queue.
		let physical = unsafe { instance.enumerate_physical_devices() }?;
		let mut adapters = Vec::new();
		for device in physical {
			// SAFETY: the physical device belongs to this instance.
			let properties = unsafe { instance.get_physical_device_properties(device) };
			let name = properties
				.device_name_as_c_str()?
				.to_string_lossy()
				.into_owned();
			let rank = match properties.device_type {
				vk::PhysicalDeviceType::DISCRETE_GPU => 0,
				vk::PhysicalDeviceType::INTEGRATED_GPU => 1,
				vk::PhysicalDeviceType::CPU => 2,
				_ => 3,
			};
			adapters.push((rank, name));
		}
		Ok(vulkan_order(adapters))
	})();
	// SAFETY: no device was created and no instance handles escape the query.
	unsafe { instance.destroy_instance(None) };
	result
}

#[cfg(any(target_os = "linux", test))]
fn vulkan_order(mut adapters: Vec<(u8, String)>) -> Vec<(u32, String)> {
	// Dawn's high-performance Vulkan order is a stable sort: discrete, integrated, CPU, unknown.
	adapters.sort_by_key(|(rank, _)| *rank);
	adapters
		.into_iter()
		.enumerate()
		.filter_map(|(index, (rank, name))| {
			// Keep indices before excluding software adapters, so later slots never shift.
			(rank != 2).then_some((index as u32, name))
		})
		.collect()
}

#[cfg(windows)]
pub fn enumerate() -> anyhow::Result<Vec<(u32, String)>> {
	use windows::Win32::Graphics::{
		Direct3D::D3D_FEATURE_LEVEL_11_0,
		Direct3D12::{D3D12CreateDevice, ID3D12Device},
		Dxgi::{
			CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND,
			DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IDXGIAdapter1, IDXGIFactory4, IDXGIFactory6,
		},
	};
	use windows::core::Interface as _;
	// SAFETY: factory/adapter COM references are owned on this discovery thread.
	unsafe {
		let factory: IDXGIFactory4 = CreateDXGIFactory1()?;
		let preferred = factory.cast::<IDXGIFactory6>().ok();
		let mut names = Vec::new();
		let mut backend_index = 0;
		for index in 0.. {
			let adapter: windows::core::Result<IDXGIAdapter1> = match &preferred {
				Some(factory) => {
					factory.EnumAdapterByGpuPreference(index, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE)
				}
				None => factory.EnumAdapters1(index),
			};
			let adapter = match adapter {
				Ok(adapter) => adapter,
				Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
				Err(error) => return Err(error.into()),
			};
			// Match Dawn's D3D12 support check without allocating a device or querying memory usage.
			if D3D12CreateDevice::<_, ID3D12Device>(
				&adapter,
				D3D_FEATURE_LEVEL_11_0,
				std::ptr::null_mut(),
			)
			.is_err()
			{
				continue;
			}
			let description = adapter.GetDesc1()?;
			if description.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0 {
				let end = description
					.Description
					.iter()
					.position(|&c| c == 0)
					.unwrap_or(description.Description.len());
				names.push((
					backend_index,
					String::from_utf16_lossy(&description.Description[..end]),
				));
			}
			backend_index += 1;
		}
		Ok(names)
	}
}

#[test]
fn preserves_backend_indices_when_sorting_and_excluding_software() {
	let names = vulkan_order(vec![
		(1, "Integrated".into()),
		(3, "Virtual".into()),
		(0, "Discrete A".into()),
		(2, "Software".into()),
		(0, "Discrete B".into()),
	]);
	assert_eq!(
		names,
		vec![
			(0, "Discrete A".into()),
			(1, "Discrete B".into()),
			(2, "Integrated".into()),
			(4, "Virtual".into())
		]
	);
}
