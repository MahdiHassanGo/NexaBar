use crate::fmt;
use objc2::rc::Retained;
use objc2::{class, msg_send, runtime::AnyObject};
use objc2_app_kit::{NSImage, NSPasteboard};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSString, NSURL};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClipboardType {
    Text,
    Image,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClipboardItem {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: ClipboardType,
    pub text: Option<String>,
    #[serde(rename = "imageFileName")]
    pub image_file_name: Option<String>,
    pub width: Option<i32>,
    pub height: Option<i32>,
    #[serde(rename = "fileSize")]
    pub file_size: Option<String>,
    #[serde(rename = "isScreenshot")]
    pub is_screenshot: Option<bool>,
    #[serde(rename = "createdAtEpoch")]
    pub created_at_epoch: f64,
}

impl ClipboardItem {
    pub fn new_text(text: String) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            kind: ClipboardType::Text,
            text: Some(text),
            image_file_name: None,
            width: None,
            height: None,
            file_size: None,
            is_screenshot: None,
            created_at_epoch: now_secs(),
        }
    }

    pub fn new_image(
        file_name: String,
        width: i32,
        height: i32,
        file_size: String,
        is_screenshot: bool,
    ) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            kind: ClipboardType::Image,
            text: None,
            image_file_name: Some(file_name),
            width: Some(width),
            height: Some(height),
            file_size: Some(file_size),
            is_screenshot: Some(is_screenshot),
            created_at_epoch: now_secs(),
        }
    }

    pub fn relative_time(&self) -> String {
        let diff = (now_secs() - self.created_at_epoch).max(0.0) as u64;
        if diff < 10 {
            "Just now".to_string()
        } else if diff < 60 {
            format!("{diff}s ago")
        } else if diff < 3600 {
            format!("{}m ago", diff / 60)
        } else {
            format!("{}h ago", diff / 3600)
        }
    }
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub struct ClipboardManager {
    last_change_count: isize,
    pub items: Vec<ClipboardItem>,
    max_items: usize,
    retention_secs: f64,
    last_purge_epoch: f64,
    pub images_dir: PathBuf,
    history_file: PathBuf,
}

impl ClipboardManager {
    pub fn new() -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        let base_dir = home.join(".nexabar");
        let images_dir = base_dir.join("clipboard_images");
        let history_file = base_dir.join("clipboard_history.json");
        let _ = fs::create_dir_all(&images_dir);

        let change_count = NSPasteboard::generalPasteboard().changeCount();
        let mut mgr = Self {
            last_change_count: change_count,
            items: Vec::new(),
            max_items: 50,
            retention_secs: 24.0 * 3600.0,
            last_purge_epoch: 0.0,
            images_dir,
            history_file,
        };
        mgr.load();
        mgr.purge_expired(true);
        mgr
    }

    pub fn poll(&mut self, force: bool) -> bool {
        let mut did_change = self.purge_expired(force);
        let pb = NSPasteboard::generalPasteboard();
        let count = pb.changeCount();
        if !force && count == self.last_change_count {
            return did_change;
        }
        self.last_change_count = count;

        // 1. Check NSImage or image file URL on pasteboard
        if let Some(image) = Self::read_pasteboard_image(&pb) {
            if let Some((png_bytes, w, h)) = Self::image_to_png(&image) {
                let file_name = format!("{}.png", uuid::Uuid::new_v4());
                let dest = self.images_dir.join(&file_name);
                if fs::write(&dest, &png_bytes).is_ok() {
                    let size_fmt = fmt::format_bytes(png_bytes.len() as u64);
                    let item = ClipboardItem::new_image(file_name, w, h, size_fmt, false);
                    self.items.insert(0, item);
                    self.trim_and_save();
                    return true;
                }
            }
        }

        // 2. Check plain text on pasteboard
        let string_type = NSString::from_str("public.utf8-plain-text");
        let legacy_type = NSString::from_str("NSStringPboardType");
        let text_opt = pb
            .stringForType(&string_type)
            .or_else(|| pb.stringForType(&legacy_type))
            .map(|s| s.to_string().trim().to_string());

        if let Some(text) = text_opt {
            if !text.is_empty() {
                if self.items.first().and_then(|i| i.text.as_deref()) == Some(text.as_str()) {
                    return did_change;
                }
                self.items.retain(|i| i.text.as_deref() != Some(text.as_str()));
                self.items.insert(0, ClipboardItem::new_text(text));
                self.trim_and_save();
                did_change = true;
            }
        }

        did_change
    }

    pub fn import_image(
        &mut self,
        path: &Path,
        is_screenshot: bool,
        copy_to_pasteboard: bool,
    ) -> Option<ClipboardItem> {
        let ns_path = NSString::from_str(&path.to_string_lossy());
        let image = NSImage::initWithContentsOfFile(NSImage::alloc(), &ns_path)?;
        let (png_bytes, w, h) = Self::image_to_png(&image)?;

        let now = now_secs();
        let matched = self
            .items
            .first()
            .filter(|first| {
                first.kind == ClipboardType::Image
                    && first.width == Some(w)
                    && first.height == Some(h)
                    && (now - first.created_at_epoch).abs() < 2.5
            })
            .cloned();
        if let Some(first) = matched {
            if copy_to_pasteboard {
                self.write_image_to_pasteboard(&image);
            }
            return Some(first);
        }

        let file_name = format!("{}.png", uuid::Uuid::new_v4());
        let dest = self.images_dir.join(&file_name);
        fs::write(&dest, &png_bytes).ok()?;

        let size_fmt = fmt::format_bytes(png_bytes.len() as u64);
        let item = ClipboardItem::new_image(file_name, w, h, size_fmt, is_screenshot);
        self.items.insert(0, item.clone());
        self.trim_and_save();

        if copy_to_pasteboard {
            self.write_image_to_pasteboard(&image);
        }

        Some(item)
    }

    pub fn copy_item(&mut self, item: &ClipboardItem) {
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        match item.kind {
            ClipboardType::Image => {
                if let Some(url) = self.image_path(item) {
                    let ns_path = NSString::from_str(&url.to_string_lossy());
                    if let Some(img) = NSImage::initWithContentsOfFile(NSImage::alloc(), &ns_path) {
                        self.write_image_to_pasteboard(&img);
                        return;
                    }
                }
            }
            ClipboardType::Text => {
                if let Some(ref text) = item.text {
                    let ns_text = NSString::from_str(text);
                    let ptype = NSString::from_str("public.utf8-plain-text");
                    pb.setString_forType(&ns_text, &ptype);
                }
            }
        }
        self.last_change_count = pb.changeCount();
    }

    pub fn delete_item(&mut self, id: &str) {
        if let Some(pos) = self.items.iter().position(|i| i.id == id) {
            let removed = self.items.remove(pos);
            if removed.kind == ClipboardType::Image {
                if let Some(name) = removed.image_file_name {
                    let _ = fs::remove_file(self.images_dir.join(name));
                }
            }
            self.save();
        }
    }

    pub fn clear(&mut self) {
        for item in &self.items {
            if item.kind == ClipboardType::Image {
                if let Some(ref name) = item.image_file_name {
                    let _ = fs::remove_file(self.images_dir.join(name));
                }
            }
        }
        self.items.clear();
        self.save();
    }

    pub fn image_path(&self, item: &ClipboardItem) -> Option<PathBuf> {
        if item.kind != ClipboardType::Image {
            return None;
        }
        item.image_file_name.as_ref().map(|f| self.images_dir.join(f))
    }

    pub fn purge_expired(&mut self, force: bool) -> bool {
        let now = now_secs();
        if !force && (now - self.last_purge_epoch) < 30.0 {
            return false;
        }
        self.last_purge_epoch = now;
        let cutoff = now - self.retention_secs;

        let mut removed_any = false;
        self.items.retain(|item| {
            if item.created_at_epoch < cutoff {
                if item.kind == ClipboardType::Image {
                    if let Some(ref name) = item.image_file_name {
                        let _ = fs::remove_file(self.images_dir.join(name));
                    }
                }
                removed_any = true;
                false
            } else {
                true
            }
        });
        if removed_any {
            self.save();
        }

        // Remove orphaned image files older than 24h
        if let Ok(entries) = fs::read_dir(&self.images_dir) {
            let active: HashSet<&str> = self
                .items
                .iter()
                .filter_map(|i| i.image_file_name.as_deref())
                .collect();
            for entry in entries.flatten() {
                let p = entry.path();
                if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                    if !active.contains(name) {
                        if let Ok(meta) = entry.metadata() {
                            if let Ok(modified) = meta.modified() {
                                let m_secs = modified
                                    .duration_since(UNIX_EPOCH)
                                    .map(|d| d.as_secs_f64())
                                    .unwrap_or(0.0);
                                if m_secs < cutoff {
                                    let _ = fs::remove_file(p);
                                }
                            }
                        }
                    }
                }
            }
        }

        removed_any
    }

    fn trim_and_save(&mut self) {
        if self.items.len() > self.max_items {
            for overflow in self.items.drain(self.max_items..) {
                if overflow.kind == ClipboardType::Image {
                    if let Some(name) = overflow.image_file_name {
                        let _ = fs::remove_file(self.images_dir.join(name));
                    }
                }
            }
        }
        self.save();
    }

    fn load(&mut self) {
        if let Ok(data) = fs::read_to_string(&self.history_file) {
            if let Ok(mut parsed) = serde_json::from_str::<Vec<ClipboardItem>>(&data) {
                parsed.truncate(self.max_items);
                self.items = parsed;
            }
        }
    }

    fn save(&self) {
        if let Ok(json) = serde_json::to_string(&self.items) {
            let _ = fs::write(&self.history_file, json);
        }
    }

    fn write_image_to_pasteboard(&mut self, image: &NSImage) {
        let pb = NSPasteboard::generalPasteboard();
        pb.clearContents();
        unsafe {
            let arr = NSArray::from_slice(&[image as &AnyObject]);
            let _: bool = msg_send![&*pb, writeObjects: &*arr];
        }
        self.last_change_count = pb.changeCount();
    }

    fn read_pasteboard_image(pb: &NSPasteboard) -> Option<Retained<NSImage>> {
        unsafe {
            let img_cls: *const AnyObject = class!(NSImage) as *const _ as *const AnyObject;
            let url_cls: *const AnyObject = class!(NSURL) as *const _ as *const AnyObject;
            let classes: Retained<NSArray<AnyObject>> =
                msg_send![class!(NSArray), arrayWithObjects: [img_cls, url_cls].as_ptr(), count: 2usize];
            let objs: Option<Retained<NSArray<AnyObject>>> =
                msg_send![pb, readObjectsForClasses: &*classes, options: std::ptr::null::<NSDictionary<NSString, AnyObject>>()];
            let objs = objs?;

            for obj in objs.iter() {
                let is_img: bool = msg_send![&*obj, isKindOfClass: class!(NSImage)];
                if is_img {
                    let img: *const AnyObject = &*obj;
                    let retained: Option<Retained<NSImage>> = Retained::retain(img as *mut NSImage);
                    if retained.is_some() {
                        return retained;
                    }
                }
                let is_url: bool = msg_send![&*obj, isKindOfClass: class!(NSURL)];
                if is_url {
                    let url_ref: &NSURL = &*((&*obj) as *const AnyObject as *const NSURL);
                    if let Some(ext) = url_ref.pathExtension() {
                        let lower = ext.to_string().to_lowercase();
                        if matches!(lower.as_str(), "png" | "jpg" | "jpeg" | "tiff" | "heic" | "webp") {
                            if let Some(path) = url_ref.path() {
                                if let Some(img) = NSImage::initWithContentsOfFile(NSImage::alloc(), &path) {
                                    return Some(img);
                                }
                            }
                        }
                    }
                }
            }
            None
        }
    }

    fn image_to_png(image: &NSImage) -> Option<(Vec<u8>, i32, i32)> {
        unsafe {
            let tiff_data = image.TIFFRepresentation()?;
            let rep: Option<Retained<AnyObject>> =
                msg_send![class!(NSBitmapImageRep), imageRepWithData: &*tiff_data];
            let rep = rep?;
            let w: isize = msg_send![&*rep, pixelsWide];
            let h: isize = msg_send![&*rep, pixelsHigh];
            if w <= 0 || h <= 0 {
                return None;
            }
            let empty_dict = NSDictionary::<NSString, AnyObject>::new();
            // NSBitmapImageFileTypePNG = 4
            let png_data: Option<Retained<NSData>> = msg_send![
                &*rep,
                representationUsingType: 4usize,
                properties: &*empty_dict
            ];
            let png_data = png_data?;
            let bytes = png_data.to_vec();
            Some((bytes, w as i32, h as i32))
        }
    }
}

use objc2::AnyThread;
