use hbb_common::{bail, base64, log, ResultType};
use image::{io::Reader, ImageFormat, ImageOutputFormat, RgbaImage};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Cursor, Read, Write},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Component, Path, PathBuf, Prefix},
    sync::{Mutex, OnceLock},
};
use winapi::um::{fileapi::GetFinalPathNameByHandleW, winnt::FILE_ATTRIBUTE_REPARSE_POINT};
use windows::{
    core::PCWSTR,
    Win32::Storage::FileSystem::{
        GetDriveTypeW, MoveFileExW, FILE_FLAG_OPEN_REPARSE_POINT, MOVEFILE_REPLACE_EXISTING,
        MOVEFILE_WRITE_THROUGH,
    },
};

const APPEARANCE: &str = "privacy-appearance-settings";
const APPLY_AS_ADMIN: &str = "privacy-appearance-apply-as-admin";
const IMAGE: &str = "privacy-appearance-image";
const LOGO: &str = "privacy-appearance-logo";
const DISCARD: &str = "privacy-appearance-discard";
const MAGIC: u32 = u32::from_le_bytes(*b"RDPA");
const VERSION: u32 = 1;
const HEADER_SIZE: usize = 16 * 4;
const MAX_INPUT: usize = 20 * 1024 * 1024;
const MAX_PIXELS: u32 = 16_000_000;
const MAX_LOGO_PIXELS: u32 = 1_000_000;
const MAX_TITLE: usize = 160;
const MAX_BUNDLE: usize = HEADER_SIZE + MAX_TITLE * 2 + (MAX_PIXELS + MAX_LOGO_PIXELS) as usize * 4;
const HIDE_STATUS_TEXT: u32 = 1 << 2;
const COMPACT_EXIT: u32 = 1 << 3;

mod elevation;

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
struct Appearance {
    mode: u32,
    layout: u32,
    tint: u32,
    background: u32,
    text_color: u32,
    text_size: u32,
    align: u32,
    position: u32,
    lock_icon: bool,
    decorations: bool,
    show_status_text: bool,
    compact_exit: bool,
    title: String,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            mode: 0,
            layout: 0,
            tint: 0,
            background: 0x101318,
            text_color: 0xffffff,
            text_size: 32,
            align: 1,
            position: 1,
            lock_icon: false,
            decorations: true,
            show_status_text: true,
            compact_exit: false,
            title: "RustDesk privacy mode is active".to_owned(),
        }
    }
}

#[derive(Default)]
struct Bundle {
    appearance: Appearance,
    image: Option<RgbaImage>,
    logo: Option<RgbaImage>,
}

#[derive(Deserialize)]
struct Update {
    appearance: Appearance,
    remove_image: bool,
    remove_logo: bool,
}

static DRAFT: OnceLock<Mutex<Bundle>> = OnceLock::new();

fn draft() -> &'static Mutex<Bundle> {
    DRAFT.get_or_init(Mutex::default)
}

pub(crate) fn read_ui_option(key: &str) -> Option<String> {
    match key {
        APPEARANCE => {
            let bundle = load().unwrap_or_default();
            Some(
                serde_json::json!({
                    "appearance": bundle.appearance,
                    "has_image": bundle.image.is_some(),
                    "has_logo": bundle.logo.is_some(),
                    "apply_access": elevation::apply_access(),
                })
                .to_string(),
            )
        }
        IMAGE | LOGO => {
            let draft = draft().lock().unwrap();
            let asset = if key == IMAGE {
                &draft.image
            } else {
                &draft.logo
            };
            Some(
                asset
                    .as_ref()
                    .and_then(|asset| {
                        let thumbnail = image::imageops::thumbnail(asset, 640, 360);
                        let mut bytes = Cursor::new(Vec::new());
                        thumbnail
                            .write_to(&mut bytes, ImageOutputFormat::Png)
                            .ok()?;
                        use base64::Engine as _;
                        Some(base64::engine::general_purpose::STANDARD.encode(bytes.into_inner()))
                    })
                    .unwrap_or_default(),
            )
        }
        _ => None,
    }
}

pub(crate) fn write_ui_option(key: &str, value: &str) -> Option<ResultType<()>> {
    match key {
        IMAGE | LOGO => Some(stage_image(key, Path::new(value))),
        APPEARANCE | APPLY_AS_ADMIN => Some(apply(value, key == APPLY_AS_ADMIN)),
        DISCARD => {
            *draft().lock().unwrap() = Bundle::default();
            Some(Ok(()))
        }
        _ => None,
    }
}

fn stage_image(key: &str, path: &Path) -> ResultType<()> {
    let limit = if key == IMAGE {
        MAX_PIXELS
    } else {
        MAX_LOGO_PIXELS
    };
    let pixels = decode_image(path, limit)?;
    let mut draft = draft().lock().unwrap();
    if key == IMAGE {
        draft.image = Some(pixels);
    } else {
        draft.logo = Some(pixels);
    }
    Ok(())
}

fn decode_image(source: &Path, max_pixels: u32) -> ResultType<RgbaImage> {
    let mut file = open_local(source)?;
    let size = file.metadata()?.len();
    if size == 0 || size > MAX_INPUT as u64 {
        bail!("Privacy images must be between 1 byte and 20 MiB");
    }
    let mut data = Vec::with_capacity(size as usize);
    Read::by_ref(&mut file)
        .take((MAX_INPUT + 1) as u64)
        .read_to_end(&mut data)?;
    if data.len() > MAX_INPUT {
        bail!("Privacy image exceeded its size limit");
    }
    let format = image::guess_format(&data)?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Bmp | ImageFormat::WebP
    ) {
        bail!("Choose a PNG, JPEG, BMP or WebP image");
    }
    let dimensions = if format == ImageFormat::WebP {
        webp_dimensions(&data, max_pixels)?
    } else {
        Reader::with_format(Cursor::new(&data), format).into_dimensions()?
    };
    checked_pixels(dimensions.0, dimensions.1, max_pixels)?;
    let mut reader = Reader::with_format(Cursor::new(&data), format);
    let mut limits = image::io::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(u64::from(max_pixels) * 8);
    reader.limits(limits);
    let decoded = reader.decode()?.into_rgba8();
    if decoded.dimensions() != dimensions {
        bail!("Privacy image dimensions changed while decoding");
    }
    Ok(decoded)
}

// image 0.24 decodes WebP while constructing its decoder, before applying Reader limits.
fn webp_dimensions(data: &[u8], max_pixels: u32) -> ResultType<(u32, u32)> {
    if data.len() < 12
        || &data[..4] != b"RIFF"
        || &data[8..12] != b"WEBP"
        || u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize != data.len() - 8
    {
        bail!("Invalid privacy WebP container");
    }
    let mut chunks = &data[12..];
    let mut canvas = None;
    let mut image = None;
    while let Some(header) = chunks.get(..8) {
        let length = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        if length > chunks.len() - 8 {
            bail!("Truncated WebP chunk");
        }
        let payload = &chunks[8..8 + length];
        let dimensions = match &header[..4] {
            b"VP8X" if payload.len() == 10 && payload[0] & 2 == 0 && canvas.is_none() => {
                let wide = |value: &[u8]| u32::from_le_bytes([value[0], value[1], value[2], 0]) + 1;
                let dimensions = (wide(&payload[4..7]), wide(&payload[7..10]));
                checked_pixels(dimensions.0, dimensions.1, max_pixels)?;
                canvas = Some(dimensions);
                None
            }
            b"VP8 "
                if payload.len() >= 10
                    && payload[0] & 1 == 0
                    && payload[3..6] == [0x9d, 0x01, 0x2a] =>
            {
                let dimension =
                    |value: &[u8]| u32::from(u16::from_le_bytes([value[0], value[1]]) & 0x3fff);
                Some((dimension(&payload[6..8]), dimension(&payload[8..10])))
            }
            b"VP8L" if payload.len() >= 5 && payload[0] == 0x2f => {
                let bits = u32::from_le_bytes([payload[1], payload[2], payload[3], payload[4]]);
                Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
            }
            b"VP8X" | b"VP8 " | b"VP8L" | b"ANIM" | b"ANMF" => {
                bail!("Choose a valid, still WebP image");
            }
            _ => None,
        };
        if let Some(dimensions) = dimensions {
            checked_pixels(dimensions.0, dimensions.1, max_pixels)?;
            if image.replace(dimensions).is_some() {
                bail!("A privacy WebP must contain one still image");
            }
        }
        let Some(rest) = chunks.get(8 + length + length % 2..) else {
            bail!("Missing WebP chunk padding");
        };
        chunks = rest;
    }
    match image {
        Some(dimensions) if chunks.is_empty() && canvas.map_or(true, |size| size == dimensions) => {
            Ok(dimensions)
        }
        _ => bail!("Invalid privacy WebP dimensions"),
    }
}

fn open_local(path: &Path) -> ResultType<File> {
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        bail!("Choose an image on a local Windows drive");
    };
    let Prefix::Disk(drive) = prefix.kind() else {
        bail!("Choose an image on a local Windows drive");
    };
    if components.next() != Some(Component::RootDir) {
        bail!("Choose an absolute local image path");
    }
    if components.any(|component| {
        !matches!(component, Component::Normal(name) if !name.to_string_lossy().contains(':'))
    }) {
        bail!("Choose a regular local image path");
    }
    if !is_local_disk(drive) {
        bail!("Privacy images are only accepted from local disks");
    }
    for ancestor in path.ancestors() {
        if fs::symlink_metadata(ancestor)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            bail!("Privacy images cannot use redirected files or folders");
        }
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        bail!("Choose a regular local image file");
    }
    let mut resolved = vec![0; 32_768];
    let length = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle().cast(),
            resolved.as_mut_ptr(),
            resolved.len() as u32,
            0,
        )
    } as usize;
    if length == 0 || length >= resolved.len() {
        bail!("Cannot confirm the privacy image is on a local disk");
    }
    let resolved = PathBuf::from(std::ffi::OsString::from_wide(&resolved[..length]));
    if !matches!(
        resolved.components().next(),
        Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::VerbatimDisk(drive) if is_local_disk(drive))
    ) {
        bail!("Privacy images are only accepted from local disks");
    }
    Ok(file)
}

fn is_local_disk(drive: u8) -> bool {
    let drive_root = [u16::from(drive), b':' as u16, b'\\' as u16, 0];
    matches!(unsafe { GetDriveTypeW(PCWSTR(drive_root.as_ptr())) }, 2 | 3)
}

fn checked_pixels(width: u32, height: u32, max_pixels: u32) -> ResultType<usize> {
    if width == 0 || height == 0 || width > 8192 || height > 8192 {
        bail!("Privacy image dimensions are out of range");
    }
    match width.checked_mul(height) {
        Some(pixels) if pixels <= max_pixels => Ok(pixels as usize * 4),
        _ => bail!("Privacy image exceeds the pixel limit"),
    }
}

pub(crate) use elevation::run_apply_command;

fn apply(value: &str, as_admin: bool) -> ResultType<()> {
    let access = elevation::apply_access();
    if access != "direct" && !(as_admin && access == "administrator") {
        bail!("Open RustDesk as a Windows administrator to apply a privacy appearance");
    }
    if value.len() > 4096 {
        bail!("Privacy appearance settings exceed their size limit");
    }
    let update: Update = serde_json::from_str(value)?;
    let mut draft = draft().lock().unwrap();
    let mut bundle = load().unwrap_or_default();
    bundle.appearance = update.appearance;
    bundle.validate()?;
    if update.remove_image {
        bundle.image = None;
    } else if let Some(image) = &draft.image {
        bundle.image = Some(image.clone());
    }
    if update.remove_logo {
        bundle.logo = None;
    } else if let Some(logo) = &draft.logo {
        bundle.logo = Some(logo.clone());
    }
    if bundle.appearance.mode == 4 && bundle.image.is_none() {
        bundle.appearance.mode = 0;
    }
    if access == "administrator" {
        elevation::publish_as_admin(&bundle)?;
    } else {
        publish(&bundle)?;
        super::win_topmost_window::reload_appearance();
    }
    *draft = Bundle::default();
    Ok(())
}

fn path() -> ResultType<PathBuf> {
    let exe = std::env::current_exe()?;
    let Some(parent) = exe.parent() else {
        bail!("RustDesk program directory is unavailable");
    };
    Ok(parent.join("privacy-appearance").join("settings.bin"))
}

fn load() -> ResultType<Bundle> {
    let mut bytes = Vec::new();
    open_local(&path()?)?
        .take((MAX_BUNDLE + 1) as u64)
        .read_to_end(&mut bytes)?;
    Bundle::decode(&bytes)
}

fn publish(bundle: &Bundle) -> ResultType<()> {
    let path = path()?;
    let Some(parent) = path.parent() else {
        bail!("Privacy appearance directory is unavailable");
    };
    match fs::create_dir(parent) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    if fs::symlink_metadata(parent)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        bail!("The privacy appearance directory cannot be redirected");
    }
    let mut payload = Vec::new();
    bundle.encode(&mut payload)?;
    let temporary = parent.join(format!("settings-{}.tmp", hbb_common::uuid::Uuid::new_v4()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let result = file.write_all(&payload).and_then(|()| file.sync_all());
    drop(file);
    let result: ResultType<()> = result.map_err(Into::into).and_then(|()| {
        let wide = |path: &Path| {
            path.as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect::<Vec<_>>()
        };
        unsafe {
            MoveFileExW(
                PCWSTR(wide(&temporary).as_ptr()),
                PCWSTR(wide(&path).as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )?;
        }
        Ok(())
    });
    if result.is_err() {
        hbb_common::allow_err!(fs::remove_file(temporary));
    }
    result
}

impl Bundle {
    fn validate(&self) -> ResultType<()> {
        let value = &self.appearance;
        if value.mode > 4
            || value.layout > 3
            || value.tint > 80
            || value.background > 0xffffff
            || value.text_color > 0xffffff
            || !(12..=96).contains(&value.text_size)
            || value.align > 2
            || value.position > 2
            || value.title.encode_utf16().count() > MAX_TITLE
            || value.title.chars().any(char::is_control)
        {
            bail!("Invalid privacy appearance settings");
        }
        Ok(())
    }

    fn encode(&self, output: &mut Vec<u8>) -> ResultType<()> {
        self.validate()?;
        let value = &self.appearance;
        let title: Vec<u16> = value.title.encode_utf16().collect();
        let dims = |image: &Option<RgbaImage>| {
            image
                .as_ref()
                .map(|image| image.dimensions())
                .unwrap_or((0, 0))
        };
        let (width, height) = dims(&self.image);
        let (logo_width, logo_height) = dims(&self.logo);
        let flags = u32::from(value.lock_icon)
            | (u32::from(value.decorations) << 1)
            | (u32::from(!value.show_status_text) * HIDE_STATUS_TEXT)
            | (u32::from(value.compact_exit) * COMPACT_EXIT);
        for field in [
            MAGIC,
            VERSION,
            value.mode,
            value.layout,
            value.tint,
            value.background,
            value.text_color,
            value.text_size,
            value.align,
            value.position,
            flags,
            width,
            height,
            logo_width,
            logo_height,
            title.len() as u32,
        ] {
            output.extend(field.to_le_bytes());
        }
        for code in title {
            output.extend(code.to_le_bytes());
        }
        for image in [&self.image, &self.logo].into_iter().flatten() {
            output.extend_from_slice(image.as_raw());
        }
        Ok(())
    }

    fn decode(bytes: &[u8]) -> ResultType<Self> {
        if bytes.len() < HEADER_SIZE || bytes.len() > MAX_BUNDLE {
            bail!("Invalid privacy appearance size");
        }
        let mut fields = [0; 16];
        for (field, chunk) in fields.iter_mut().zip(bytes[..HEADER_SIZE].chunks_exact(4)) {
            *field = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        if fields[0] != MAGIC || fields[1] != VERSION || fields[15] as usize > MAX_TITLE {
            bail!("Unsupported privacy appearance version");
        }
        let title_end = HEADER_SIZE + fields[15] as usize * 2;
        let Some(title) = bytes.get(HEADER_SIZE..title_end) else {
            bail!("Missing privacy status text");
        };
        let title = String::from_utf16(
            &title
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect::<Vec<_>>(),
        )?;
        let mut offset = title_end;
        let mut asset = |width, height, limit| -> ResultType<Option<RgbaImage>> {
            if width == 0 && height == 0 {
                return Ok(None);
            }
            let length = checked_pixels(width, height, limit)?;
            let Some(pixels) = bytes.get(offset..offset + length) else {
                bail!("Truncated privacy appearance image");
            };
            offset += length;
            Ok(RgbaImage::from_raw(width, height, pixels.to_vec()))
        };
        let image = asset(fields[11], fields[12], MAX_PIXELS)?;
        let logo = asset(fields[13], fields[14], MAX_LOGO_PIXELS)?;
        if offset != bytes.len() {
            bail!("Unexpected privacy appearance data");
        }
        let bundle = Self {
            appearance: Appearance {
                mode: fields[2],
                layout: fields[3],
                tint: fields[4],
                background: fields[5],
                text_color: fields[6],
                text_size: fields[7],
                align: fields[8],
                position: fields[9],
                lock_icon: fields[10] & 1 != 0,
                decorations: fields[10] & 2 != 0,
                show_status_text: fields[10] & HIDE_STATUS_TEXT == 0,
                compact_exit: fields[10] & COMPACT_EXIT != 0,
                title,
            },
            image,
            logo,
        };
        bundle.validate()?;
        Ok(bundle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_appearance_round_trips_before_rendering() {
        let mut bundle = Bundle::default();
        bundle.appearance.mode = 4;
        bundle.appearance.title = "Example privacy screen".into();
        bundle.image = Some(RgbaImage::from_pixel(2, 3, image::Rgba([20, 30, 40, 255])));
        let mut bytes = Vec::new();
        bundle.encode(&mut bytes).unwrap();
        let decoded = Bundle::decode(&bytes).unwrap();
        assert_eq!(decoded.appearance.title, bundle.appearance.title);
        assert!(decoded.appearance.show_status_text);
        assert!(!decoded.appearance.compact_exit);
        assert_eq!(decoded.image, bundle.image);
        assert!(Bundle::decode(&bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    fn explicit_empty_and_disabled_status_survive_reload() {
        for title in ["", " \u{2003} "] {
            let mut bundle = Bundle::default();
            bundle.appearance.title = title.into();
            bundle.appearance.show_status_text = false;
            bundle.appearance.compact_exit = true;
            let mut bytes = Vec::new();
            bundle.encode(&mut bytes).unwrap();
            let saved = Bundle::decode(&bytes).unwrap().appearance;
            assert_eq!(saved.title, title);
            assert!(!saved.show_status_text);
            assert!(saved.compact_exit);
        }
    }

    #[test]
    fn local_import_decodes_supported_rasters_and_rejects_corruption() {
        let directory = std::env::temp_dir().join(hbb_common::uuid::Uuid::new_v4().to_string());
        fs::create_dir(&directory).unwrap();
        let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            2,
            3,
            image::Rgb([32, 64, 128]),
        ));
        let result = (|| -> ResultType<()> {
            for (extension, format) in [
                ("png", ImageOutputFormat::Png),
                ("jpg", ImageOutputFormat::Jpeg(90)),
                ("bmp", ImageOutputFormat::Bmp),
                ("webp", ImageOutputFormat::WebP),
            ] {
                let path = directory.join(format!("wallpaper.{extension}"));
                image.write_to(&mut File::create(&path)?, format)?;
                assert_eq!(decode_image(&path, MAX_PIXELS)?.dimensions(), (2, 3));
                assert!(decode_image(&path, 5).is_err());
            }
            let path = directory.join("broken.png");
            fs::write(&path, b"\x89PNG\r\n\x1a\n")?;
            assert!(decode_image(&path, MAX_PIXELS).is_err());
            Ok(())
        })();
        for file in fs::read_dir(&directory).unwrap() {
            fs::remove_file(file.unwrap().path()).unwrap();
        }
        fs::remove_dir(directory).unwrap();
        result.unwrap();
    }

    #[test]
    fn webp_preflight_bounds_image_and_rejects_animation() {
        let data = b"RIFF\x12\0\0\0WEBPVP8L\x05\0\0\0\x2f\x01\x80\0\0\0";
        assert_eq!(webp_dimensions(data, MAX_PIXELS).unwrap(), (2, 3));
        assert!(webp_dimensions(data, 5).is_err());
        assert!(webp_dimensions(&data[..data.len() - 1], MAX_PIXELS).is_err());
        let mut animated = data.to_vec();
        animated[12..16].copy_from_slice(b"ANIM");
        assert!(webp_dimensions(&animated, MAX_PIXELS).is_err());
    }
}
