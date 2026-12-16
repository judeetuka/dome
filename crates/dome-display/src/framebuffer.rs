//! The pixels a display serves and the handle that shares them.
//!
//! Every pixel is four bytes in row-major order: blue, green, red, unused (zero). That is
//! the little-endian value 0x00RRGGBB, which is also the pixel format ServerInit
//! advertises, so a Raw RFB update can send these bytes unchanged.

use std::sync::{Arc, Mutex, MutexGuard};

use crate::DisplayError;

/// Bytes per pixel in every framebuffer.
pub const BYTES_PER_PIXEL: usize = 4;

/// Upper bound on framebuffer storage, so a bad dimension pair fails instead of aborting.
pub(crate) const MAX_FRAMEBUFFER_BYTES: usize = 256 * 1024 * 1024;

/// One 24-bit colour.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Rgb {
    /// Red channel.
    pub red: u8,
    /// Green channel.
    pub green: u8,
    /// Blue channel.
    pub blue: u8,
}

impl Rgb {
    /// Build a colour from its three channels.
    pub const fn new(red: u8, green: u8, blue: u8) -> Self {
        Self { red, green, blue }
    }

    const fn to_bgrx(self) -> [u8; BYTES_PER_PIXEL] {
        [self.blue, self.green, self.red, 0]
    }
}

/// A fixed-size pixel buffer in BGRX layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Framebuffer {
    width: u16,
    height: u16,
    pixels: Vec<u8>,
}

impl Framebuffer {
    /// Allocate a black framebuffer of `width` x `height` pixels.
    pub fn new(width: u16, height: u16) -> Result<Self, DisplayError> {
        if width == 0 {
            return Err(DisplayError::ZeroWidth);
        }
        if height == 0 {
            return Err(DisplayError::ZeroHeight);
        }
        let byte_len = usize::from(width)
            .checked_mul(usize::from(height))
            .and_then(|pixels| pixels.checked_mul(BYTES_PER_PIXEL))
            .filter(|bytes| *bytes <= MAX_FRAMEBUFFER_BYTES)
            .ok_or(DisplayError::FramebufferTooLarge { width, height })?;
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(byte_len)
            .map_err(|_| DisplayError::FramebufferAllocation { width, height })?;
        pixels.resize(byte_len, 0);
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    /// Width in pixels.
    pub const fn width(&self) -> u16 {
        self.width
    }

    /// Height in pixels.
    pub const fn height(&self) -> u16 {
        self.height
    }

    /// The raw row-major bytes: four per pixel, blue, green, red, unused.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Mutable access for a producer that writes whole frames itself.
    ///
    /// The layout is the same four bytes per pixel contract as [`pixels`](Self::pixels).
    pub fn pixels_mut(&mut self) -> &mut [u8] {
        &mut self.pixels
    }

    /// Set one pixel.
    pub fn set_pixel(&mut self, x: u16, y: u16, color: Rgb) -> Result<(), DisplayError> {
        let offset = self.offset(x, y)?;
        self.pixels[offset..offset + BYTES_PER_PIXEL].copy_from_slice(&color.to_bgrx());
        Ok(())
    }

    /// Read one pixel, or `None` when the coordinate is outside the framebuffer.
    pub fn pixel(&self, x: u16, y: u16) -> Option<Rgb> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let offset = self.offset_unchecked(x, y);
        Some(Rgb {
            red: self.pixels[offset + 2],
            green: self.pixels[offset + 1],
            blue: self.pixels[offset],
        })
    }

    /// Fill every pixel with `color`.
    pub fn fill(&mut self, color: Rgb) {
        let bytes = color.to_bgrx();
        for pixel in self.pixels.as_chunks_mut::<BYTES_PER_PIXEL>().0 {
            pixel.copy_from_slice(&bytes);
        }
    }

    fn offset(&self, x: u16, y: u16) -> Result<usize, DisplayError> {
        if x >= self.width || y >= self.height {
            return Err(DisplayError::OutOfBounds {
                x,
                y,
                width: self.width,
                height: self.height,
            });
        }
        Ok(self.offset_unchecked(x, y))
    }

    fn offset_unchecked(&self, x: u16, y: u16) -> usize {
        (usize::from(y) * usize::from(self.width) + usize::from(x)) * BYTES_PER_PIXEL
    }
}

/// A framebuffer that can be cloned and shared between a producer and every display
/// connection.
#[derive(Debug, Clone)]
pub struct SharedFramebuffer {
    inner: Arc<Mutex<Framebuffer>>,
}

impl SharedFramebuffer {
    /// Wrap a framebuffer for sharing.
    pub fn new(framebuffer: Framebuffer) -> Self {
        Self {
            inner: Arc::new(Mutex::new(framebuffer)),
        }
    }

    /// Lock the framebuffer, reporting a poisoned lock instead of unwrapping it.
    pub fn lock(&self) -> Result<MutexGuard<'_, Framebuffer>, DisplayError> {
        self.inner
            .lock()
            .map_err(|_| DisplayError::FramebufferPoisoned)
    }
}

impl From<Framebuffer> for SharedFramebuffer {
    fn from(framebuffer: Framebuffer) -> Self {
        Self::new(framebuffer)
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;

    #[test]
    fn constructor_rejects_bad_dimensions() {
        assert!(matches!(
            Framebuffer::new(0, 1),
            Err(DisplayError::ZeroWidth)
        ));
        assert!(matches!(
            Framebuffer::new(1, 0),
            Err(DisplayError::ZeroHeight)
        ));
        assert!(matches!(
            Framebuffer::new(u16::MAX, u16::MAX),
            Err(DisplayError::FramebufferTooLarge { .. })
        ));
    }

    #[test]
    fn pixels_are_bgrx_and_out_of_bounds_is_refused() {
        let mut framebuffer = Framebuffer::new(2, 1).expect("framebuffer");
        assert_eq!(framebuffer.width(), 2);
        assert_eq!(framebuffer.height(), 1);
        assert_eq!(framebuffer.pixels(), &[0, 0, 0, 0, 0, 0, 0, 0]);

        framebuffer
            .set_pixel(0, 0, Rgb::new(10, 20, 30))
            .expect("set pixel");
        framebuffer
            .set_pixel(1, 0, Rgb::new(40, 50, 60))
            .expect("set pixel");
        assert_eq!(framebuffer.pixels(), &[30, 20, 10, 0, 60, 50, 40, 0]);
        assert_eq!(framebuffer.pixel(0, 0), Some(Rgb::new(10, 20, 30)));
        assert_eq!(framebuffer.pixel(1, 0), Some(Rgb::new(40, 50, 60)));
        assert_eq!(framebuffer.pixel(2, 0), None);
        assert_eq!(framebuffer.pixel(0, 1), None);
        assert!(matches!(
            framebuffer.set_pixel(2, 0, Rgb::new(0, 0, 0)),
            Err(DisplayError::OutOfBounds {
                x: 2,
                y: 0,
                width: 2,
                height: 1
            })
        ));
        assert!(matches!(
            framebuffer.set_pixel(0, 1, Rgb::new(0, 0, 0)),
            Err(DisplayError::OutOfBounds {
                x: 0,
                y: 1,
                width: 2,
                height: 1
            })
        ));
    }

    #[test]
    fn fill_and_mutable_bytes_cover_every_pixel() {
        let mut framebuffer = Framebuffer::new(2, 2).expect("framebuffer");
        framebuffer.fill(Rgb::new(1, 2, 3));
        assert_eq!(framebuffer.pixel(0, 0), Some(Rgb::new(1, 2, 3)));
        assert_eq!(framebuffer.pixel(1, 1), Some(Rgb::new(1, 2, 3)));
        assert_eq!(
            framebuffer.pixels(),
            &[3, 2, 1, 0, 3, 2, 1, 0, 3, 2, 1, 0, 3, 2, 1, 0]
        );
        framebuffer.pixels_mut()[0] = 9;
        assert_eq!(framebuffer.pixel(0, 0), Some(Rgb::new(1, 2, 9)));
    }

    #[test]
    fn clones_share_one_framebuffer_and_poison_is_reported() {
        let shared = SharedFramebuffer::new(Framebuffer::new(1, 1).expect("framebuffer"));
        let clone = shared.clone();
        clone.lock().expect("lock").fill(Rgb::new(7, 8, 9));
        assert_eq!(
            shared.lock().expect("lock").pixel(0, 0),
            Some(Rgb::new(7, 8, 9))
        );

        let poisoner = shared.clone();
        let _ = thread::spawn(move || {
            let _guard = poisoner.lock().expect("lock");
            panic!("poison the lock");
        })
        .join();
        assert!(matches!(
            shared.lock(),
            Err(DisplayError::FramebufferPoisoned)
        ));
    }
}
