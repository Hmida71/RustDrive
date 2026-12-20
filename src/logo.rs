//! Embedded RustDrive brand assets (emblem PNG, wordmark PNG, and multi-size ICO).
use std::io::Write;
use std::path::{Path, PathBuf};

const EMBLEM_PNG: &[u8] = include_bytes!("../assets/logo.png");
const WORDMARK_PNG: &[u8] = include_bytes!("../assets/logo-wordmark.png");

fn decode_png(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder.read_info().expect("valid embedded png");
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).expect("png frame");
    let mut rgba = match info.color_type {
        png::ColorType::Rgba => buf[..info.buffer_size()].to_vec(),
        png::ColorType::Rgb => {
            let src = &buf[..info.buffer_size()];
            let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
            for px in src.chunks_exact(3) {
                out.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            out
        }
        _ => vec![0; (info.width * info.height * 4) as usize],
    };
    // Un-premultiply? Embedded PNGs are straight RGBA.
    let _ = &mut rgba;
    (info.width, info.height, rgba)
}

fn resize_rgba(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    if sw == dw && sh == dh {
        return src.to_vec();
    }
    let mut out = vec![0u8; (dw * dh * 4) as usize];
    // Area-averaged bilinear sampling for crisp downscaling at small icon sizes.
    let sx_scale = sw as f32 / dw as f32;
    let sy_scale = sh as f32 / dh as f32;
    let samples_x = sx_scale.ceil().max(1.0) as u32;
    let samples_y = sy_scale.ceil().max(1.0) as u32;
    let samples = samples_x.min(4);
    let samples_v = samples_y.min(4);
    for dy in 0..dh {
        for dx in 0..dw {
            let mut r = 0.0f32;
            let mut g = 0.0f32;
            let mut b = 0.0f32;
            let mut a = 0.0f32;
            let mut n = 0.0f32;
            for sy_i in 0..samples_v {
                for sx_i in 0..samples {
                    let fx = ((dx as f32 + (sx_i as f32 + 0.5) / samples as f32) * sx_scale - 0.5).clamp(0.0, (sw - 1) as f32);
                    let fy = ((dy as f32 + (sy_i as f32 + 0.5) / samples_v as f32) * sy_scale - 0.5).clamp(0.0, (sh - 1) as f32);
                    let x0 = fx.floor() as u32;
                    let y0 = fy.floor() as u32;
                    let x1 = (x0 + 1).min(sw - 1);
                    let y1 = (y0 + 1).min(sh - 1);
                    let tx = fx - x0 as f32;
                    let ty = fy - y0 as f32;
                    let sample = |px: u32, py: u32| -> [f32; 4] {
                        let i = ((py * sw + px) * 4) as usize;
                        let alpha = src[i + 3] as f32 / 255.0;
                        [src[i] as f32 * alpha, src[i + 1] as f32 * alpha, src[i + 2] as f32 * alpha, alpha]
                    };
                    let p00 = sample(x0, y0);
                    let p10 = sample(x1, y0);
                    let p01 = sample(x0, y1);
                    let p11 = sample(x1, y1);
                    let w00 = (1.0 - tx) * (1.0 - ty);
                    let w10 = tx * (1.0 - ty);
                    let w01 = (1.0 - tx) * ty;
                    let w11 = tx * ty;
                    r += p00[0] * w00 + p10[0] * w10 + p01[0] * w01 + p11[0] * w11;
                    g += p00[1] * w00 + p10[1] * w10 + p01[1] * w01 + p11[1] * w11;
                    b += p00[2] * w00 + p10[2] * w10 + p01[2] * w01 + p11[2] * w11;
                    a += p00[3] * w00 + p10[3] * w10 + p01[3] * w01 + p11[3] * w11;
                    n += 1.0;
                }
            }
            let alpha = (a / n).clamp(0.0, 1.0);
            let idx = ((dy * dw + dx) * 4) as usize;
            if alpha > 0.001 {
                out[idx] = ((r / a).clamp(0.0, 255.0)).round() as u8;
                out[idx + 1] = ((g / a).clamp(0.0, 255.0)).round() as u8;
                out[idx + 2] = ((b / a).clamp(0.0, 255.0)).round() as u8;
                out[idx + 3] = (alpha * 255.0).round() as u8;
            }
        }
    }
    out
}

pub fn render(size: u32) -> Vec<u8> {
    let (w, h, rgba) = decode_png(EMBLEM_PNG);
    resize_rgba(&rgba, w, h, size, size)
}

#[allow(dead_code)]
pub fn wordmark() -> (u32, u32, Vec<u8>) {
    decode_png(WORDMARK_PNG)
}

fn encode_png(size: u32, rgba: &[u8]) -> Vec<u8> {
    let mut buf = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut buf, size, size);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().expect("png header");
        writer.write_image_data(rgba).expect("png data");
    }
    buf
}

pub fn ensure_logo(dir: &Path) -> Option<PathBuf> {
    let _ = std::fs::create_dir_all(dir);
    let png_path = dir.join("logo.png");
    let ico_path = dir.join("logo.ico");

    if std::fs::write(&png_path, EMBLEM_PNG).is_err() {
        return None;
    }

    let (w, h, base_rgba) = decode_png(EMBLEM_PNG);
    let sizes: [u32; 6] = [16, 24, 32, 48, 64, 256];
    let mut images: Vec<(u32, Vec<u8>)> = Vec::new();
    for s in sizes {
        let rgba = resize_rgba(&base_rgba, w, h, s, s);
        images.push((s, encode_png(s, &rgba)));
    }
    let mut ico: Vec<u8> = Vec::new();
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type icon
    ico.extend_from_slice(&(images.len() as u16).to_le_bytes());
    let mut offset: u32 = 6 + 16 * images.len() as u32;
    for (s, data) in &images {
        let dim: u8 = if *s >= 256 { 0 } else { *s as u8 };
        ico.push(dim);
        ico.push(dim);
        ico.push(0);
        ico.push(0);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(data.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in &images {
        ico.extend_from_slice(data);
    }
    if let Ok(mut f) = std::fs::File::create(&ico_path) {
        if f.write_all(&ico).is_err() {
            return None;
        }
    } else {
        return None;
    }
    Some(ico_path)
}
