//! GIF 动图解码与播放状态（简单帧合成，不含 Previous 还原）。

use std::time::Duration;

use eframe::egui;

const MAX_FRAMES: usize = 400;

pub struct Animation {
    frames: Vec<egui::ColorImage>,
    delays: Vec<Duration>,
    current: usize,
    elapsed: Duration,
}

impl Animation {
    pub fn load(path: &std::path::Path) -> Option<Self> {
        let file = std::fs::File::open(path).ok()?;
        let mut opts = gif::DecodeOptions::new();
        opts.set_color_output(gif::ColorOutput::RGBA);
        let mut dec = opts.read_info(std::io::BufReader::new(file)).ok()?;
        let (w, h) = (dec.width() as usize, dec.height() as usize);
        if w == 0 || h == 0 {
            return None;
        }

        let mut canvas = vec![0u8; w * h * 4];
        let mut frames = Vec::new();
        let mut delays = Vec::new();
        while let Some(frame) = dec.read_next_frame().ok().flatten() {
            if frames.len() >= MAX_FRAMES {
                break;
            }
            let (fw, fh) = (frame.width as usize, frame.height as usize);
            // Previous 处置：本帧结束后恢复到此帧绘制前的画布
            let prev_canvas = (frame.dispose == gif::DisposalMethod::Previous)
                .then(|| canvas.clone());
            for y in 0..fh {
                for x in 0..fw {
                    let si = (y * fw + x) * 4;
                    if frame.buffer[si + 3] == 0 {
                        continue; // 透明像素保留画布旧值
                    }
                    let dx = frame.left as usize + x;
                    let dy = frame.top as usize + y;
                    if dx < w && dy < h {
                        let di = (dy * w + dx) * 4;
                        canvas[di..di + 4].copy_from_slice(&frame.buffer[si..si + 4]);
                    }
                }
            }
            frames.push(egui::ColorImage::from_rgba_unmultiplied([w, h], &canvas));
            delays.push(match frame.delay {
                0 => Duration::from_millis(100),
                cs => Duration::from_millis(cs as u64 * 10),
            });
            // Background 清除本帧区域；Previous 恢复快照
            if frame.dispose == gif::DisposalMethod::Background {
                for y in 0..fh {
                    for x in 0..fw {
                        let dx = frame.left as usize + x;
                        let dy = frame.top as usize + y;
                        if dx < w && dy < h {
                            let di = (dy * w + dx) * 4;
                            canvas[di..di + 4].fill(0);
                        }
                    }
                }
            }
            if let Some(prev) = prev_canvas {
                canvas = prev;
            }
        }
        if frames.is_empty() {
            return None;
        }
        Some(Self {
            frames,
            delays,
            current: 0,
            elapsed: Duration::ZERO,
        })
    }

    pub fn frame(&self) -> &egui::ColorImage {
        &self.frames[self.current]
    }

    pub fn frame_delay(&self) -> Duration {
        self.delays[self.current]
    }

    /// 推进播放，返回帧是否变化（需要换纹理）。
    pub fn advance(&mut self, dt: Duration) -> bool {
        if self.frames.len() <= 1 {
            return false;
        }
        self.elapsed += dt;
        let mut moved = false;
        while self.elapsed >= self.delays[self.current] {
            self.elapsed -= self.delays[self.current];
            self.current = (self.current + 1) % self.frames.len();
            moved = true;
        }
        moved
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake() -> Animation {
        let mk = |v: u8| egui::ColorImage::from_rgba_unmultiplied([1, 1], &[v, 0, 0, 255]);
        Animation {
            frames: vec![mk(1), mk(2), mk(3)],
            delays: vec![
                Duration::from_millis(100),
                Duration::from_millis(100),
                Duration::from_millis(100),
            ],
            current: 0,
            elapsed: Duration::ZERO,
        }
    }

    #[test]
    fn advances_and_wraps() {
        let mut a = fake();
        assert!(!a.advance(Duration::from_millis(50)));
        assert_eq!(a.current, 0);
        assert!(a.advance(Duration::from_millis(60)));
        assert_eq!(a.current, 1);
        assert!(a.advance(Duration::from_millis(250)));
        assert_eq!(a.current, 0); // 1+2 帧后回绕
    }

    #[test]
    fn single_frame_never_moves() {
        let mut a = fake();
        a.frames.truncate(1);
        assert!(!a.advance(Duration::from_secs(10)));
    }
}
