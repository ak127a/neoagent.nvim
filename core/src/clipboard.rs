use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{anyhow, Context, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::providers::command_exists;
use crate::render::read_image_dimensions;
use crate::store::cache_dir;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipboardCapabilities {
    pub os: String,
    pub backend: String,
    pub supports_rich_html: bool,
    pub supports_image_copy: bool,
    pub supports_image_paste: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PastedImage {
    pub path: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub size_bytes: u64,
    pub mime_type: String,
}

pub fn detect_capabilities() -> ClipboardCapabilities {
    if cfg!(target_os = "macos") {
        return ClipboardCapabilities {
            os: "macos".to_string(),
            backend: "nspasteboard (osascript/pbcopy)".to_string(),
            supports_rich_html: true,
            supports_image_copy: true,
            supports_image_paste: true,
        };
    }

    let is_wayland = std::env::var("WAYLAND_DISPLAY")
        .map(|v| !v.is_empty())
        .unwrap_or(false);
    if is_wayland && command_exists("wl-copy") {
        return ClipboardCapabilities {
            os: "linux".to_string(),
            backend: "wayland (wl-clipboard)".to_string(),
            supports_rich_html: true,
            supports_image_copy: true,
            supports_image_paste: command_exists("wl-paste"),
        };
    }
    if command_exists("xclip") {
        return ClipboardCapabilities {
            os: "linux".to_string(),
            backend: "x11 (xclip)".to_string(),
            supports_rich_html: true,
            supports_image_copy: true,
            supports_image_paste: true,
        };
    }
    if command_exists("xsel") {
        return ClipboardCapabilities {
            os: "linux".to_string(),
            backend: "x11 (xsel)".to_string(),
            supports_rich_html: false,
            supports_image_copy: false,
            supports_image_paste: false,
        };
    }

    ClipboardCapabilities {
        os: std::env::consts::OS.to_string(),
        backend: "none".to_string(),
        supports_rich_html: false,
        supports_image_copy: false,
        supports_image_paste: false,
    }
}

/// Copies rich HTML + plain text simultaneously so Slack, Notion, Google Docs, and
/// plain-text editors all receive the best representation (e.g., native Slack tables!).
pub fn copy_html_and_plain(html: &str, plain: &str) -> Result<String> {
    if cfg!(target_os = "macos") {
        copy_macos_html_and_plain(html, plain)?;
        return Ok("Copied rich HTML + Markdown table to macOS clipboard (Slack-ready)".to_string());
    }

    let is_wayland = std::env::var("WAYLAND_DISPLAY")
        .map(|v| !v.is_empty())
        .unwrap_or(false);

    if is_wayland && command_exists("wl-copy") {
        // Spawn wl-copy detached with null stdio so its Wayland selection server never blocks us
        spawn_pipe_detached("wl-copy", &["--type", "text/html"], html.as_bytes())?;
        return Ok("Copied HTML table to Wayland clipboard (Slack-ready)".to_string());
    }

    if command_exists("xclip") {
        spawn_pipe_detached(
            "xclip",
            &["-selection", "clipboard", "-t", "text/html", "-i"],
            html.as_bytes(),
        )?;
        return Ok("Copied HTML table to X11 clipboard (Slack-ready)".to_string());
    }

    copy_plain_text(plain)?;
    Ok("Copied GFM Markdown table to clipboard (install wl-copy or xclip for HTML MIME)".to_string())
}

pub fn copy_plain_text(text: &str) -> Result<String> {
    if cfg!(target_os = "macos") {
        run_pipe("pbcopy", &[], text.as_bytes())?;
        return Ok("Copied to macOS clipboard".to_string());
    }
    let is_wayland = std::env::var("WAYLAND_DISPLAY")
        .map(|v| !v.is_empty())
        .unwrap_or(false);
    if is_wayland && command_exists("wl-copy") {
        spawn_pipe_detached("wl-copy", &["--type", "text/plain;charset=utf-8"], text.as_bytes())?;
        return Ok("Copied to Wayland clipboard".to_string());
    }
    if command_exists("xclip") {
        spawn_pipe_detached("xclip", &["-selection", "clipboard", "-i"], text.as_bytes())?;
        return Ok("Copied to X11 clipboard".to_string());
    }
    if command_exists("xsel") {
        run_pipe("xsel", &["--clipboard", "--input"], text.as_bytes())?;
        return Ok("Copied to X11 clipboard".to_string());
    }
    Err(anyhow!(
        "No clipboard tool found. On Linux install `wl-clipboard` (Wayland) or `xclip` (X11)."
    ))
}

pub fn copy_image_file(path: &str) -> Result<String> {
    let p = Path::new(path);
    if !p.exists() {
        return Err(anyhow!("image file not found: {}", path));
    }
    let bytes = std::fs::read(p).with_context(|| format!("failed to read {}", path))?;

    if cfg!(target_os = "macos") {
        copy_macos_png(path)?;
        return Ok("Copied image to macOS clipboard".to_string());
    }

    let is_wayland = std::env::var("WAYLAND_DISPLAY")
        .map(|v| !v.is_empty())
        .unwrap_or(false);
    if is_wayland && command_exists("wl-copy") {
        spawn_pipe_detached("wl-copy", &["--type", "image/png"], &bytes)?;
        return Ok("Copied PNG image to Wayland clipboard".to_string());
    }
    if command_exists("xclip") {
        spawn_pipe_detached(
            "xclip",
            &["-selection", "clipboard", "-t", "image/png", "-i"],
            &bytes,
        )?;
        return Ok("Copied PNG image to X11 clipboard".to_string());
    }
    Err(anyhow!(
        "No image clipboard backend available. Install `wl-clipboard` (Wayland) or `xclip` (X11)."
    ))
}

/// Reads an image from the OS clipboard and saves it as a PNG file in the NeoAgent
/// attachments cache. Works even on terminals without inline graphics support!
pub fn paste_image_to_cache() -> Result<PastedImage> {
    let dir = cache_dir()?.join("attachments");
    std::fs::create_dir_all(&dir)?;
    let out_path = dir.join(format!("paste-{}.png", uuid::Uuid::new_v4()));

    if cfg!(target_os = "macos") {
        paste_macos_image(&out_path)?;
    } else {
        let is_wayland = std::env::var("WAYLAND_DISPLAY")
            .map(|v| !v.is_empty())
            .unwrap_or(false);
        if is_wayland && command_exists("wl-paste") {
            let output = Command::new("wl-paste")
                .args(["--no-newline", "--type", "image/png"])
                .output()
                .context("failed to run wl-paste")?;
            if !output.status.success() || output.stdout.is_empty() {
                return Err(anyhow!(
                    "No PNG image found in Wayland clipboard (try copying a screenshot first)"
                ));
            }
            std::fs::write(&out_path, &output.stdout)?;
        } else if command_exists("xclip") {
            let output = Command::new("xclip")
                .args(["-selection", "clipboard", "-t", "image/png", "-o"])
                .output()
                .context("failed to run xclip")?;
            if !output.status.success() || output.stdout.is_empty() {
                return Err(anyhow!(
                    "No PNG image found in X11 clipboard (try copying a screenshot first)"
                ));
            }
            std::fs::write(&out_path, &output.stdout)?;
        } else {
            return Err(anyhow!(
                "Image paste requires `wl-paste` (Wayland) or `xclip` (X11) on Linux."
            ));
        }
    }

    let meta = std::fs::metadata(&out_path)?;
    let dims = read_image_dimensions(&out_path);
    Ok(PastedImage {
        path: out_path.to_string_lossy().to_string(),
        width: dims.map(|d| d.0),
        height: dims.map(|d| d.1),
        size_bytes: meta.len(),
        mime_type: "image/png".to_string(),
    })
}

fn copy_macos_html_and_plain(html: &str, plain: &str) -> Result<()> {
    let html_b64 = base64::engine::general_purpose::STANDARD.encode(html.as_bytes());
    let plain_b64 = base64::engine::general_purpose::STANDARD.encode(plain.as_bytes());
    let script = format!(
        r#"
ObjC.import('AppKit');
ObjC.import('Foundation');
function decodeB64(b64) {{
  var data = $.NSData.alloc.initWithBase64EncodedStringOptions(b64, 0);
  return $.NSString.alloc.initWithDataEncoding(data, $.NSUTF8StringEncoding);
}}
var pb = $.NSPasteboard.generalPasteboard;
pb.clearContents;
pb.setStringForType(decodeB64({:?}), 'public.html');
pb.setStringForType(decodeB64({:?}), 'public.utf8-plain-text');
"#,
        html_b64, plain_b64
    );
    let status = Command::new("osascript")
        .args(["-l", "JavaScript", "-e", &script])
        .status()
        .context("failed to invoke osascript for macOS clipboard")?;
    if !status.success() {
        return Err(anyhow!("osascript failed to set HTML+plain clipboard"));
    }
    Ok(())
}

fn copy_macos_png(path: &str) -> Result<()> {
    let script = format!(
        r#"
ObjC.import('AppKit');
ObjC.import('Foundation');
var data = $.NSData.dataWithContentsOfFile({:?});
var pb = $.NSPasteboard.generalPasteboard;
pb.clearContents;
pb.setDataForType(data, 'public.png');
"#,
        path
    );
    let status = Command::new("osascript")
        .args(["-l", "JavaScript", "-e", &script])
        .status()
        .context("failed to invoke osascript for macOS image copy")?;
    if !status.success() {
        return Err(anyhow!("osascript failed to copy PNG image"));
    }
    Ok(())
}

fn paste_macos_image(out_path: &Path) -> Result<()> {
    let script = format!(
        r#"
ObjC.import('AppKit');
ObjC.import('Foundation');
var pb = $.NSPasteboard.generalPasteboard;
var data = pb.dataForType('public.png');
if (!data || data.isNil()) {{
  var tiff = pb.dataForType('public.tiff');
  if (tiff && !tiff.isNil()) {{
    var rep = $.NSBitmapImageRep.imageRepWithData(tiff);
    data = rep.representationUsingTypeProperties($.NSBitmapImageFileTypePNG, $({{}}));
  }}
}}
if (!data || data.isNil()) {{
  throw new Error('NO_IMAGE');
}}
data.writeToFileAtomically({:?}, true);
"#,
        out_path.to_string_lossy()
    );
    let output = Command::new("osascript")
        .args(["-l", "JavaScript", "-e", &script])
        .output()
        .context("failed to invoke osascript for macOS image paste")?;
    if !output.status.success() || !out_path.exists() {
        return Err(anyhow!("No image found in macOS clipboard"));
    }
    Ok(())
}

fn run_pipe(bin: &str, args: &[&str], input: &[u8]) -> Result<()> {
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to spawn {}", bin))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input)?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(anyhow!(
            "{} failed: {}",
            bin,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(())
}

fn spawn_pipe_detached(bin: &str, args: &[&str], input: &[u8]) -> Result<()> {
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("failed to spawn {}", bin))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input)?;
    }
    // Intentionally do not block on wait() because X11/Wayland clipboard daemons
    // stay alive in the background until another app replaces the clipboard.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}
