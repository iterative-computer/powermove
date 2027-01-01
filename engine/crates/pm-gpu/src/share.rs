//! Pictures that two devices on one card share (Linux).
//!
//! The engine draws on a device of its own and the window on another, so a
//! long frame never waits in the window's queue and a lost engine device
//! takes nothing of the window with it. What passes between them is the
//! memory of a picture (`VK_KHR_external_memory_fd`), never its bytes.
//!
//! The two follow one rule instead of a semaphore: a picture is lent only
//! once the card has drawn it, in the state a shader samples
//! ([`SharedPicture::ready`]), and is drawn into again only once nobody
//! holds a loan of it. So neither device ever waits for the other.

use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::sync::Arc;

use ash::vk;
use pm_protocol::common::Size;
use wgpu::hal::api::Vulkan;

const KIND: vk::ExternalMemoryHandleTypeFlags = vk::ExternalMemoryHandleTypeFlags::OPAQUE_FD;

#[derive(Debug, thiserror::Error)]
pub enum ShareError {
    #[error("this card doesn't share its memory (VK_KHR_external_memory_fd)")]
    Unsupported,
    #[error("the picture is on another card than the window")]
    OtherCard,
    #[error("{0:?} is not a format of shared pictures")]
    Format(wgpu::TextureFormat),
    #[error("picture size {0:?} is outside 1..16384")]
    Size(Size),
    #[error("{0}: {1}")]
    Vulkan(&'static str, vk::Result),
}

/// The card a device is on, and its driver: only the same two can open each
/// other's memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Card([u8; 32]);

impl Card {
    pub fn of(device: &wgpu::Device) -> Option<Card> {
        // SAFETY: only read, while the device is alive.
        let hal = unsafe { device.as_hal::<Vulkan>() }?;
        Some(Self::read(hal.shared_instance().raw_instance(), hal.raw_physical_device()))
    }
    pub(crate) fn of_adapter(adapter: &wgpu::Adapter) -> Option<Card> {
        // SAFETY: only read, while the adapter is alive.
        let hal = unsafe { adapter.as_hal::<Vulkan>() }?;
        Some(Self::read(hal.shared_instance().raw_instance(), hal.raw_physical_device()))
    }
    fn read(instance: &ash::Instance, card: vk::PhysicalDevice) -> Card {
        let mut ids = vk::PhysicalDeviceIDProperties::default();
        let mut all = vk::PhysicalDeviceProperties2::default().push_next(&mut ids);
        // SAFETY: a query of a live card with a chain that outlives it.
        unsafe { instance.get_physical_device_properties2(card, &mut all) };
        let mut both = [0; 32];
        both[..16].copy_from_slice(&ids.device_uuid);
        both[16..].copy_from_slice(&ids.driver_uuid);
        Card(both)
    }
}

/// A picture on one device whose memory others on the card can open.
pub struct SharedPicture {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub size: Size,
    memory: OwnedFd,
    card: Card,
}

impl SharedPicture {
    pub fn create(
        device: &wgpu::Device,
        size: Size,
        format: wgpu::TextureFormat,
    ) -> Result<Self, ShareError> {
        if !(1..=16384).contains(&size.width) || !(1..=16384).contains(&size.height) {
            return Err(ShareError::Size(size));
        }
        let card = Card::of(device).ok_or(ShareError::Unsupported)?;
        let (texture, memory) = image(device, size, format, None)?;
        Ok(Self {
            view: texture.create_view(&wgpu::TextureViewDescriptor::default()),
            texture,
            size,
            memory: memory.ok_or(ShareError::Unsupported)?,
            card,
        })
    }

    pub fn card(&self) -> Card {
        self.card
    }

    /// Ends `encoder`'s work on the picture: from here on others may sample
    /// it, once the card is done with what was recorded.
    pub fn ready(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.transition_resources(
            std::iter::empty(),
            std::iter::once(wgpu::wgt::TextureTransition {
                texture: &self.texture,
                selector: None,
                state: wgpu::TextureUses::RESOURCE,
            }),
        );
    }

    /// The same picture on `device`.
    pub fn open(&self, device: &wgpu::Device) -> Result<OpenedPicture, ShareError> {
        if Card::of(device) != Some(self.card) {
            return Err(ShareError::OtherCard);
        }
        let memory = self
            .memory
            .try_clone()
            .map_err(|_| ShareError::Vulkan("dup", vk::Result::ERROR_TOO_MANY_OBJECTS))?;
        let (texture, _) = image(device, self.size, self.texture.format(), Some(memory))?;
        Ok(OpenedPicture {
            device: device.clone(),
            texture: Arc::new(texture),
        })
    }
}

/// A [`SharedPicture`] as another device sees it.
pub struct OpenedPicture {
    device: wgpu::Device,
    texture: Arc<wgpu::Texture>,
}

impl OpenedPicture {
    /// A texture to sample the picture by. `back` goes when the texture is
    /// let go and the device has finished all it drew with it.
    pub fn lend(&self, back: impl Send + Sync + 'static) -> wgpu::Texture {
        let kept = self.texture.clone();
        let desc = descriptor(self.texture.size(), self.texture.format());
        // SAFETY: the image stays while the callback holds its owner, and it
        // was made with this descriptor. A lent picture is in this state.
        unsafe {
            let raw = self
                .texture
                .as_hal::<Vulkan>()
                .expect("opened on Vulkan")
                .raw_handle();
            let hal = self.device.as_hal::<Vulkan>().expect("opened on Vulkan");
            let texture = hal.texture_from_raw(
                raw,
                &hal_descriptor(&desc),
                Some(Box::new(move || drop((kept, back)))),
                wgpu::hal::vulkan::TextureMemory::External,
            );
            drop(hal);
            self.device
                .create_texture_from_hal::<Vulkan>(texture, &desc, wgpu::TextureUses::RESOURCE)
        }
    }
}

fn descriptor(
    size: wgpu::Extent3d,
    format: wgpu::TextureFormat,
) -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor {
        label: Some("shared picture"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    }
}

fn hal_descriptor(desc: &wgpu::TextureDescriptor) -> wgpu::hal::TextureDescriptor<'static> {
    wgpu::hal::TextureDescriptor {
        label: None,
        size: desc.size,
        mip_level_count: desc.mip_level_count,
        sample_count: desc.sample_count,
        dimension: desc.dimension,
        format: desc.format,
        usage: wgpu::TextureUses::COLOR_TARGET
            | wgpu::TextureUses::COPY_SRC
            | wgpu::TextureUses::COPY_DST
            | wgpu::TextureUses::RESOURCE,
        memory_flags: wgpu::hal::MemoryFlags::empty(),
        view_formats: Vec::new(),
    }
}

/// An image with memory of its own, and the file others open it by; or one
/// on the memory of `from`. Both are made alike, as the card asks for.
fn image(
    device: &wgpu::Device,
    size: Size,
    format: wgpu::TextureFormat,
    from: Option<OwnedFd>,
) -> Result<(wgpu::Texture, Option<OwnedFd>), ShareError> {
    let raw_format = match format {
        wgpu::TextureFormat::Rgba8Unorm => vk::Format::R8G8B8A8_UNORM,
        wgpu::TextureFormat::Rgba16Float => vk::Format::R16G16B16A16_SFLOAT,
        other => return Err(ShareError::Format(other)),
    };
    if !device
        .features()
        .contains(wgpu::Features::VULKAN_EXTERNAL_MEMORY_FD)
    {
        return Err(ShareError::Unsupported);
    }
    // SAFETY: everything below is made on this one live device, by it.
    let hal = unsafe { device.as_hal::<Vulkan>() }.ok_or(ShareError::Unsupported)?;
    let (raw, instance) = (hal.raw_device(), hal.shared_instance().raw_instance());
    let failed = |what| move |error| ShareError::Vulkan(what, error);
    let mut external = vk::ExternalMemoryImageCreateInfo::default().handle_types(KIND);
    let info = vk::ImageCreateInfo::default()
        .image_type(vk::ImageType::TYPE_2D)
        .format(raw_format)
        .extent(vk::Extent3D { width: size.width, height: size.height, depth: 1 })
        .mip_levels(1)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .tiling(vk::ImageTiling::OPTIMAL)
        .usage(
            vk::ImageUsageFlags::COLOR_ATTACHMENT
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_SRC
                | vk::ImageUsageFlags::TRANSFER_DST,
        )
        .push_next(&mut external);
    let desc = descriptor(
        wgpu::Extent3d { width: size.width, height: size.height, depth_or_array_layers: 1 },
        format,
    );
    let opened = from.is_some();
    // SAFETY: as above. What was made is destroyed when a later step fails,
    // and is the texture's when none does.
    unsafe {
        let image = raw.create_image(&info, None).map_err(failed("vkCreateImage"))?;
        let undo = |error| {
            raw.destroy_image(image, None);
            error
        };
        let needs = raw.get_image_memory_requirements(image);
        let kinds = instance.get_physical_device_memory_properties(hal.raw_physical_device());
        let kind = kinds
            .memory_types_as_slice()
            .iter()
            .enumerate()
            .position(|(i, kind)| {
                needs.memory_type_bits & (1 << i) != 0
                    && kind.property_flags.contains(vk::MemoryPropertyFlags::DEVICE_LOCAL)
            })
            .ok_or(ShareError::Unsupported)
            .map_err(undo)?;
        let mut own = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let mut export = vk::ExportMemoryAllocateInfo::default().handle_types(KIND);
        let mut import = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(KIND)
            .fd(from.as_ref().map_or(-1, |fd| fd.as_raw_fd()));
        let info = vk::MemoryAllocateInfo::default()
            .allocation_size(needs.size)
            .memory_type_index(kind as u32)
            .push_next(&mut own);
        let info = if opened { info.push_next(&mut import) } else { info.push_next(&mut export) };
        let memory = raw
            .allocate_memory(&info, None)
            .map_err(failed("vkAllocateMemory"))
            .map_err(undo)?;
        // An imported file belongs to the memory now.
        let _ = from.map(IntoRawFd::into_raw_fd);
        let undo = |error| {
            raw.destroy_image(image, None);
            raw.free_memory(memory, None);
            error
        };
        raw.bind_image_memory(image, memory, 0)
            .map_err(failed("vkBindImageMemory"))
            .map_err(undo)?;
        let file = if opened {
            None
        } else {
            let files = ash::khr::external_memory_fd::Device::new(instance, raw);
            let info = vk::MemoryGetFdInfoKHR::default().memory(memory).handle_type(KIND);
            let file = files.get_memory_fd(&info).map_err(failed("vkGetMemoryFdKHR")).map_err(undo)?;
            Some(OwnedFd::from_raw_fd(file))
        };
        let texture = hal.texture_from_raw(
            image,
            &hal_descriptor(&desc),
            None,
            wgpu::hal::vulkan::TextureMemory::Dedicated(memory),
        );
        drop(hal);
        let state = if opened {
            wgpu::TextureUses::RESOURCE
        } else {
            wgpu::TextureUses::UNINITIALIZED
        };
        Ok((device.create_texture_from_hal::<Vulkan>(texture, &desc, state), file))
    }
}
