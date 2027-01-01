use anyhow::{bail, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use domain::ImageAttachment;
use std::{
    io::{Cursor, Read},
    path::Path,
};

const MAX_IMAGE: usize = 10 * 1024 * 1024;
const MAX_PIXELS: usize = 16_000_000;
const LARGE_PASTE: usize = 1000;
pub(super) const MAX_PASTE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Draft {
    items: Vec<Item>,
    next: usize,
}
struct Item {
    label: String,
    content: Content,
}
enum Content {
    Text(String),
    Image(ImageAttachment),
}
impl Draft {
    fn insert(&mut self, input: &mut String, cursor: &mut usize, content: Content, label: String) {
        self.next += 1;
        let mut label = label;
        while input.contains(&label) {
            self.next += 1;
            label = format!("[粘贴 #{}]", self.next);
        }
        input.insert_str(*cursor, &label);
        *cursor += label.len();
        self.items.push(Item { label, content });
    }
    pub fn paste(&mut self, input: &mut String, cursor: &mut usize, raw: &str) -> Result<()> {
        if raw.len() > MAX_PASTE_BYTES {
            bail!("单次文本粘贴不能超过 4 MB");
        }
        let text = raw.replace("\r\n", "\n").replace('\r', "\n");
        if let Some(image) = image_path(&text)? {
            self.image(input, cursor, image)?;
        } else if text.chars().count() > LARGE_PASTE {
            let label = format!(
                "[粘贴内容 {} 字符 #{}]",
                text.chars().count(),
                self.next + 1
            );
            self.insert(input, cursor, Content::Text(text), label);
        } else {
            input.insert_str(*cursor, &text);
            *cursor += text.len();
        }
        Ok(())
    }
    pub fn image(
        &mut self,
        input: &mut String,
        cursor: &mut usize,
        image: ImageAttachment,
    ) -> Result<()> {
        self.images(input, cursor, vec![image])
    }
    pub fn images(
        &mut self,
        input: &mut String,
        cursor: &mut usize,
        images: Vec<ImageAttachment>,
    ) -> Result<()> {
        let mut count = images.len();
        let mut size: usize = images.iter().map(|image| image.data_base64.len()).sum();
        for item in &self.items {
            if input.contains(&item.label) {
                if let Content::Image(existing) = &item.content {
                    count += 1;
                    size += existing.data_base64.len();
                }
            }
        }
        if count > 4 || size > 20 * 1024 * 1024 * 4 / 3 + 8 {
            bail!("每条消息最多 4 张图片，合计不超过 20 MB");
        }
        for image in images {
            let label = format!("[图片 #{}]", self.next + 1);
            self.insert(input, cursor, Content::Image(image), label);
        }
        Ok(())
    }
    pub fn expand(&self, text: &str) -> (String, Vec<ImageAttachment>) {
        let mut result = String::new();
        let mut images = Vec::new();
        let mut remaining = text;
        let mut used = vec![false; self.items.len()];
        while let Some((offset, index)) = self
            .items
            .iter()
            .enumerate()
            .filter(|(i, _)| !used[*i])
            .filter_map(|(i, item)| remaining.find(&item.label).map(|offset| (offset, i)))
            .min()
        {
            result.push_str(&remaining[..offset]);
            let item = &self.items[index];
            match &item.content {
                Content::Text(value) => result.push_str(value),
                Content::Image(image) => images.push(image.clone()),
            }
            remaining = &remaining[offset + item.label.len()..];
            used[index] = true;
        }
        result.push_str(remaining);
        (result, images)
    }
    pub fn delete_atom(&mut self, input: &mut String, cursor: &mut usize, back: bool) -> bool {
        for (index, item) in self.items.iter().enumerate() {
            if let Some(start) = input.find(&item.label) {
                let end = start + item.label.len();
                if (back && *cursor > start && *cursor <= end)
                    || (!back && *cursor >= start && *cursor < end)
                {
                    input.replace_range(start..end, "");
                    *cursor = start;
                    self.items.remove(index);
                    return true;
                }
            }
        }
        false
    }
    pub fn move_atom(&self, input: &str, cursor: &mut usize, left: bool) -> bool {
        for item in &self.items {
            if let Some(start) = input.find(&item.label) {
                let end = start + item.label.len();
                if left && *cursor > start && *cursor <= end {
                    *cursor = start;
                    return true;
                }
                if !left && *cursor >= start && *cursor < end {
                    *cursor = end;
                    return true;
                }
            }
        }
        false
    }
    pub fn clear(&mut self) {
        self.items.clear();
    }
}
fn from_bytes(bytes: Vec<u8>) -> Result<Option<ImageAttachment>> {
    let format = match image::guess_format(&bytes) {
        Ok(f) => f,
        Err(_) => return Ok(None),
    };
    let media = match format {
        image::ImageFormat::Png => "image/png",
        image::ImageFormat::Jpeg => "image/jpeg",
        image::ImageFormat::Gif => "image/gif",
        image::ImageFormat::WebP => "image/webp",
        _ => return Ok(None),
    };
    if bytes.len() > MAX_IMAGE {
        bail!("图片超过 10 MB");
    }
    let (width, height) = image::ImageReader::with_format(Cursor::new(&bytes), format)
        .into_dimensions()
        .context("图片内容无效")?;
    if (width as u64) * (height as u64) > MAX_PIXELS as u64 {
        bail!("图片超过 1600 万像素");
    }
    Ok(Some(ImageAttachment {
        media_type: media.into(),
        data_base64: STANDARD.encode(bytes),
    }))
}
fn image_path(raw: &str) -> Result<Option<ImageAttachment>> {
    let raw = raw.trim();
    let raw = raw
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .or_else(|| raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
        .unwrap_or(raw);
    if raw.contains('\n') || raw.len() > 4096 {
        return Ok(None);
    }
    let path = if let Ok(url) = url::Url::parse(raw) {
        if url.scheme() == "file" {
            url.to_file_path().ok()
        } else {
            None
        }
    } else {
        None
    }
    .unwrap_or_else(|| {
        let path = Path::new(raw);
        if path.exists() || raw.starts_with("\\\\") || raw.as_bytes().get(1) == Some(&b':') {
            path.to_owned()
        } else {
            shlex::split(raw)
                .filter(|v| v.len() == 1)
                .map(|v| v[0].clone().into())
                .unwrap_or_else(|| path.to_owned())
        }
    });
    image_file(&path)
}
fn image_file(path: &Path) -> Result<Option<ImageAttachment>> {
    let Ok(meta) = std::fs::metadata(path) else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Ok(None);
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp") {
        return Ok(None);
    }
    if meta.len() > MAX_IMAGE as u64 {
        bail!("图片超过 10 MB");
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path).context("读取图片失败")?;
    if !file.metadata()?.is_file() {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.take((MAX_IMAGE + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_IMAGE {
        bail!("图片超过 10 MB");
    }
    from_bytes(bytes)
}
pub(super) fn clipboard_images() -> Result<Vec<ImageAttachment>> {
    let mut cb = arboard::Clipboard::new().context("无法访问剪贴板")?;
    if let Ok(files) = cb.get().file_list() {
        if !files.is_empty() {
            let mut images = Vec::new();
            for file in files {
                let Some(image) = image_file(&file)? else {
                    return Ok(Vec::new());
                };
                images.push(image);
                if images.len() > 4 {
                    bail!("每条消息最多 4 张图片");
                }
            }
            return Ok(images);
        }
    }
    let image = match cb.get_image() {
        Ok(image) => image,
        Err(arboard::Error::ContentNotAvailable) => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    Ok(clipboard_pixels(image)?.into_iter().collect())
}
fn clipboard_pixels(image: arboard::ImageData<'_>) -> Result<Option<ImageAttachment>> {
    let pixels = image
        .width
        .checked_mul(image.height)
        .context("图片尺寸无效")?;
    if pixels > MAX_PIXELS {
        bail!("图片超过 1600 万像素");
    }
    let rgba = image::RgbaImage::from_raw(
        image.width as u32,
        image.height as u32,
        image.bytes.into_owned(),
    )
    .context("剪贴板图片无效")?;
    let mut bytes = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(rgba).write_to(&mut bytes, image::ImageFormat::Png)?;
    from_bytes(bytes.into_inner())
}
pub(super) fn clipboard_text() -> Result<String> {
    let mut clipboard = arboard::Clipboard::new()?;
    if let Ok(files) = clipboard.get().file_list() {
        if !files.is_empty() {
            return Ok(files
                .iter()
                .map(|path| path.to_string_lossy())
                .collect::<Vec<_>>()
                .join("\n"));
        }
    }
    Ok(clipboard.get_text()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clipboard_pixels_become_a_valid_png_attachment() {
        let image = arboard::ImageData {
            width: 1,
            height: 1,
            bytes: vec![255, 0, 0, 255].into(),
        };
        let attachment = clipboard_pixels(image).unwrap().unwrap();
        assert_eq!(attachment.media_type, "image/png");
        let bytes = STANDARD.decode(attachment.data_base64).unwrap();
        assert_eq!(
            image::load_from_memory(&bytes)
                .unwrap()
                .to_rgba8()
                .get_pixel(0, 0)
                .0,
            [255, 0, 0, 255]
        );
    }
    #[test]
    fn long_pastes_are_atomic_and_expand_without_reinterpreting_contents() {
        let mut draft = Draft::default();
        let mut input = String::from("前");
        let mut cursor = input.len();
        let long = format!("{}\r\n{}", "中".repeat(1000), "[粘贴内容 1001 字符 #2]");
        draft.paste(&mut input, &mut cursor, &long).unwrap();
        assert!(input.contains("[粘贴内容"));
        draft
            .paste(&mut input, &mut cursor, &"b".repeat(1001))
            .unwrap();
        let (expanded, images) = draft.expand(&input);
        assert_eq!(
            expanded,
            format!("前{}{}", long.replace("\r\n", "\n"), "b".repeat(1001))
        );
        assert!(images.is_empty());
        assert!(draft.delete_atom(&mut input, &mut cursor, true));
        assert_eq!(
            draft.expand(&input).0,
            format!("前{}", long.replace("\r\n", "\n"))
        );
    }
    #[test]
    fn pasted_image_path_is_attached_and_removed_atomically() {
        let dir = std::env::temp_dir().join(format!("aster-paste-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test image.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 255]))
            .save(&path)
            .unwrap();
        let mut draft = Draft::default();
        let mut input = String::new();
        let mut cursor = 0;
        draft
            .paste(&mut input, &mut cursor, &format!("\"{}\"", path.display()))
            .unwrap();
        assert_eq!(input, "[图片 #1]");
        let (text, images) = draft.expand(&input);
        assert!(text.is_empty());
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].media_type, "image/png");
        assert!(draft.delete_atom(&mut input, &mut cursor, true));
        assert!(draft.expand(&input).1.is_empty());
        let url = url::Url::from_file_path(&path).unwrap();
        draft.paste(&mut input, &mut cursor, url.as_str()).unwrap();
        assert_eq!(draft.expand(&input).1.len(), 1);
        assert!(draft.delete_atom(&mut input, &mut cursor, true));
        #[cfg(unix)]
        {
            let escaped = path.to_str().unwrap().replace(' ', "\\ ");
            draft.paste(&mut input, &mut cursor, &escaped).unwrap();
            assert_eq!(draft.expand(&input).1.len(), 1);
        }
        let before = input.clone();
        let image = images[0].clone();
        assert!(draft
            .images(&mut input, &mut cursor, vec![image; 5])
            .is_err());
        assert_eq!(input, before);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
