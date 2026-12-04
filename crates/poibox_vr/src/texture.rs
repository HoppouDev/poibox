//! Persistent SteamVR texture, on its own queue so desktop submissions cannot race OpenVR.

use anyhow::{Context, ensure};
use ash::{Entry, vk};
use vk::Handle;

use super::{PANEL_HEIGHT, PANEL_WIDTH};

pub(super) struct Texture {
	_entry: Entry,
	instance: ash::Instance,
	device: Option<ash::Device>,
	physical: vk::PhysicalDevice,
	queue: vk::Queue,
	family: u32,
	pool: vk::CommandPool,
	command: vk::CommandBuffer,
	fence: vk::Fence,
	image: vk::Image,
	image_memory: vk::DeviceMemory,
	buffer: vk::Buffer,
	buffer_memory: vk::DeviceMemory,
	initialized: bool,
}

impl Texture {
	pub fn new(context: &openvr::Context) -> anyhow::Result<Self> {
		// SAFETY: the loader is retained for the lifetime of every Vulkan object.
		let entry = unsafe { Entry::load() }.context("Vulkan is required for the SteamVR panel")?;
		let compositor = context.compositor()?;
		let extensions = compositor.vulkan_instance_extensions_required();
		let names: Vec<_> = extensions.iter().map(|name| name.as_ptr()).collect();
		let application = vk::ApplicationInfo::default()
			.application_name(c"poibox")
			.api_version(vk::API_VERSION_1_1);
		// SAFETY: extension strings and application info remain live for creation.
		let instance = unsafe {
			entry.create_instance(
				&vk::InstanceCreateInfo::default()
					.application_info(&application)
					.enabled_extension_names(&names),
				None,
			)
		}?;
		let mut texture = Self {
			_entry: entry,
			instance,
			device: None,
			physical: vk::PhysicalDevice::null(),
			queue: vk::Queue::null(),
			family: 0,
			pool: vk::CommandPool::null(),
			command: vk::CommandBuffer::null(),
			fence: vk::Fence::null(),
			image: vk::Image::null(),
			image_memory: vk::DeviceMemory::null(),
			buffer: vk::Buffer::null(),
			buffer_memory: vk::DeviceMemory::null(),
			initialized: false,
		};
		texture.initialize(context, &compositor)?;
		Ok(texture)
	}

	fn initialize(
		&mut self,
		context: &openvr::Context,
		compositor: &openvr::Compositor,
	) -> anyhow::Result<()> {
		self.physical = vk::PhysicalDevice::from_raw(
			context
				.system()?
				.vulkan_output_device(self.instance.handle().as_raw() as usize as *mut _)
				.context("SteamVR did not identify its Vulkan graphics device")?
				as usize as u64,
		);
		// SAFETY: the physical device was returned for our live instance; all calls stay on this thread.
		unsafe {
			self.family = self
				.instance
				.get_physical_device_queue_family_properties(self.physical)
				.iter()
				.position(|family| family.queue_flags.contains(vk::QueueFlags::GRAPHICS))
				.context("SteamVR graphics device has no graphics queue")?
				as u32;
			let extensions = compositor
				.vulkan_device_extensions_required(self.physical.as_raw() as usize as *mut _);
			let names: Vec<_> = extensions.iter().map(|name| name.as_ptr()).collect();
			let queues = [vk::DeviceQueueCreateInfo::default()
				.queue_family_index(self.family)
				.queue_priorities(&[1.0])];
			self.device = Some(
				self.instance.create_device(
					self.physical,
					&vk::DeviceCreateInfo::default()
						.queue_create_infos(&queues)
						.enabled_extension_names(&names),
					None,
				)?,
			);
			let device = self.device.as_ref().unwrap();
			self.queue = device.get_device_queue(self.family, 0);
			self.pool = device.create_command_pool(
				&vk::CommandPoolCreateInfo::default()
					.queue_family_index(self.family)
					.flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
				None,
			)?;
			self.command = device.allocate_command_buffers(
				&vk::CommandBufferAllocateInfo::default()
					.command_pool(self.pool)
					.level(vk::CommandBufferLevel::PRIMARY)
					.command_buffer_count(1),
			)?[0];
			self.fence = device.create_fence(
				&vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED),
				None,
			)?;
			self.image = device.create_image(
				&vk::ImageCreateInfo::default()
					.image_type(vk::ImageType::TYPE_2D)
					.format(vk::Format::R8G8B8A8_UNORM)
					.extent(vk::Extent3D {
						width: PANEL_WIDTH,
						height: PANEL_HEIGHT,
						depth: 1,
					})
					.mip_levels(1)
					.array_layers(1)
					.samples(vk::SampleCountFlags::TYPE_1)
					.tiling(vk::ImageTiling::OPTIMAL)
					.usage(
						vk::ImageUsageFlags::TRANSFER_DST
							| vk::ImageUsageFlags::TRANSFER_SRC
							| vk::ImageUsageFlags::SAMPLED,
					),
				None,
			)?;
			self.image_memory = self.allocate(
				device.get_image_memory_requirements(self.image),
				vk::MemoryPropertyFlags::DEVICE_LOCAL,
			)?;
			device.bind_image_memory(self.image, self.image_memory, 0)?;
			self.buffer = device.create_buffer(
				&vk::BufferCreateInfo::default()
					.size(u64::from(PANEL_WIDTH) * u64::from(PANEL_HEIGHT) * 4)
					.usage(vk::BufferUsageFlags::TRANSFER_SRC),
				None,
			)?;
			self.buffer_memory = self.allocate(
				device.get_buffer_memory_requirements(self.buffer),
				vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
			)?;
			device.bind_buffer_memory(self.buffer, self.buffer_memory, 0)?;
		}
		Ok(())
	}

	fn allocate(
		&self,
		requirements: vk::MemoryRequirements,
		flags: vk::MemoryPropertyFlags,
	) -> anyhow::Result<vk::DeviceMemory> {
		// SAFETY: queried requirements and selected memory type belong to this physical device.
		unsafe {
			let properties = self
				.instance
				.get_physical_device_memory_properties(self.physical);
			let index = properties.memory_types[..properties.memory_type_count as usize]
				.iter()
				.enumerate()
				.position(|(index, memory)| {
					requirements.memory_type_bits & (1 << index) != 0
						&& memory.property_flags.contains(flags)
				})
				.context("Vulkan has no suitable dashboard texture memory")?;
			Ok(self.device.as_ref().unwrap().allocate_memory(
				&vk::MemoryAllocateInfo::default()
					.allocation_size(requirements.size)
					.memory_type_index(index as u32),
				None,
			)?)
		}
	}

	pub fn upload(&mut self, pixels: &[u8]) -> anyhow::Result<()> {
		ensure!(
			pixels.len() == (PANEL_WIDTH * PANEL_HEIGHT * 4) as usize,
			"invalid dashboard image size"
		);
		let device = self.device.as_ref().unwrap();
		// SAFETY: the fence covers our previous copy and OpenVR's use of the same image/queue.
		unsafe {
			device
				.wait_for_fences(&[self.fence], true, 1_000_000_000)
				.context("SteamVR texture upload timed out")?;
			device.reset_fences(&[self.fence])?;
			let mapped = device.map_memory(
				self.buffer_memory,
				0,
				pixels.len() as u64,
				vk::MemoryMapFlags::empty(),
			)?;
			std::ptr::copy_nonoverlapping(pixels.as_ptr(), mapped.cast(), pixels.len());
			device.unmap_memory(self.buffer_memory);
			device.reset_command_buffer(self.command, vk::CommandBufferResetFlags::empty())?;
			device.begin_command_buffer(
				self.command,
				&vk::CommandBufferBeginInfo::default()
					.flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
			)?;
			let range = vk::ImageSubresourceRange::default()
				.aspect_mask(vk::ImageAspectFlags::COLOR)
				.level_count(1)
				.layer_count(1);
			let barrier = vk::ImageMemoryBarrier::default()
				.image(self.image)
				.subresource_range(range)
				.src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
				.dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
				.old_layout(if self.initialized {
					vk::ImageLayout::TRANSFER_SRC_OPTIMAL
				} else {
					vk::ImageLayout::UNDEFINED
				})
				.new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
				.src_access_mask(if self.initialized {
					vk::AccessFlags::TRANSFER_READ
				} else {
					vk::AccessFlags::empty()
				})
				.dst_access_mask(vk::AccessFlags::TRANSFER_WRITE);
			device.cmd_pipeline_barrier(
				self.command,
				vk::PipelineStageFlags::ALL_COMMANDS,
				vk::PipelineStageFlags::TRANSFER,
				vk::DependencyFlags::empty(),
				&[],
				&[],
				&[barrier],
			);
			device.cmd_copy_buffer_to_image(
				self.command,
				self.buffer,
				self.image,
				vk::ImageLayout::TRANSFER_DST_OPTIMAL,
				&[vk::BufferImageCopy::default()
					.image_subresource(
						vk::ImageSubresourceLayers::default()
							.aspect_mask(vk::ImageAspectFlags::COLOR)
							.layer_count(1),
					)
					.image_extent(vk::Extent3D {
						width: PANEL_WIDTH,
						height: PANEL_HEIGHT,
						depth: 1,
					})],
			);
			device.cmd_pipeline_barrier(
				self.command,
				vk::PipelineStageFlags::TRANSFER,
				vk::PipelineStageFlags::TRANSFER,
				vk::DependencyFlags::empty(),
				&[],
				&[],
				&[barrier
					.old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
					.new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
					.src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
					.dst_access_mask(vk::AccessFlags::TRANSFER_READ)],
			);
			device.end_command_buffer(self.command)?;
			device.queue_submit(
				self.queue,
				&[vk::SubmitInfo::default().command_buffers(&[self.command])],
				vk::Fence::null(),
			)?;
		}
		self.initialized = true;
		Ok(())
	}

	pub fn descriptor(&self) -> openvr_sys::VRVulkanTextureData_t {
		openvr_sys::VRVulkanTextureData_t {
			m_nImage: self.image.as_raw(),
			m_pDevice: self.device.as_ref().unwrap().handle().as_raw() as usize as *mut _,
			m_pPhysicalDevice: self.physical.as_raw() as usize as *mut _,
			m_pInstance: self.instance.handle().as_raw() as usize as *mut _,
			m_pQueue: self.queue.as_raw() as usize as *mut _,
			m_nQueueFamilyIndex: self.family,
			m_nWidth: PANEL_WIDTH,
			m_nHeight: PANEL_HEIGHT,
			m_nFormat: vk::Format::R8G8B8A8_UNORM.as_raw() as u32,
			m_nSampleCount: 1,
		}
	}

	pub fn finish(&self) -> anyhow::Result<()> {
		// SAFETY: this empty submission fences all work OpenVR just scheduled on our private queue.
		unsafe {
			self.device.as_ref().unwrap().queue_submit(
				self.queue,
				&[vk::SubmitInfo::default()],
				self.fence,
			)?;
		}
		Ok(())
	}
}

impl Drop for Texture {
	fn drop(&mut self) {
		// SAFETY: normal teardown occurs after OpenVR shutdown; null handles cover partial construction.
		unsafe {
			if let Some(device) = &self.device {
				let _ = device.device_wait_idle();
				device.destroy_fence(self.fence, None);
				device.destroy_command_pool(self.pool, None);
				device.destroy_buffer(self.buffer, None);
				device.free_memory(self.buffer_memory, None);
				device.destroy_image(self.image, None);
				device.free_memory(self.image_memory, None);
				device.destroy_device(None);
			}
			self.instance.destroy_instance(None);
		}
	}
}
