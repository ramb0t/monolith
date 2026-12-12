use drm::buffer::{Buffer, DrmFourcc};
use drm::control::dumbbuffer::DumbBuffer;
use drm::control::{
    connector, crtc, framebuffer, Device as ControlDevice, Event, Mode, ModeTypeFlags,
    PageFlipFlags,
};
use drm::Device;
use std::fs::{File, OpenOptions};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::os::unix::fs::OpenOptionsExt;
use tiny_skia::Pixmap;

struct Card(File);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl Device for Card {}
impl ControlDevice for Card {}

struct Slot {
    db: DumbBuffer,
    fb: framebuffer::Handle,
    map_ptr: *mut u8,
    map_len: usize,
}

impl Slot {
    fn as_u32_mut(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.map_ptr as *mut u32, self.map_len / 4) }
    }

    fn as_bytes_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.map_ptr, self.map_len) }
    }
}

pub struct DrmDisplay {
    card: Card,
    conn: connector::Handle,
    crtc: crtc::Handle,
    mode: Mode,
    slots: [Slot; 2],
    front: usize,
    rotation: u16,
    brightness: u8,
}

impl DrmDisplay {
    pub fn open(
        device_path: &str,
        want_connector: &str,
        rotation: u16,
        brightness: u8,
    ) -> Result<Self, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_CLOEXEC)
            .open(device_path)
            .map_err(|e| format!("failed to open {device_path}: {e}"))?;
        let card = Card(file);

        let res = card
            .resource_handles()
            .map_err(|e| format!("drm resource_handles failed: {e}"))?;

        let mut chosen_conn = None;
        for &ch in res.connectors() {
            let Ok(info) = card.get_connector(ch, true) else {
                continue;
            };
            if info.state() != connector::State::Connected {
                continue;
            }
            let name = format!("{}-{}", info.interface().as_str(), info.interface_id());
            if want_connector.is_empty() || name == want_connector {
                chosen_conn = Some((ch, info, name));
                break;
            }
        }
        let (conn, conn_info, conn_name) = chosen_conn.ok_or_else(|| {
            format!(
                "no connected DRM connector matching '{}' on {device_path}",
                if want_connector.is_empty() { "*" } else { want_connector }
            )
        })?;

        let mode = conn_info
            .modes()
            .iter()
            .find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED))
            .or_else(|| conn_info.modes().first())
            .copied()
            .ok_or_else(|| format!("connector {conn_name} has no display modes"))?;

        let crtc = find_crtc(&card, &res, &conn_info)
            .ok_or_else(|| format!("no available CRTC for {conn_name}"))?;

        let (mw, mh) = mode.size();
        eprintln!(
            "monolith: using {device_path} connector={conn_name} mode={}x{}@{}Hz rotation={rotation}° brightness={brightness}%",
            mw,
            mh,
            mode.vrefresh()
        );

        let slot0 = create_slot(&card, mw as u32, mh as u32)?;
        let slot1 = create_slot(&card, mw as u32, mh as u32)?;

        // Ensure DPMS is On before modesetting
        set_dpms(&card, conn, 0);

        card.set_crtc(crtc, Some(slot0.fb), (0, 0), &[conn], Some(mode))
            .map_err(|e| {
                format!(
                    "drm set_crtc failed on {device_path} ({e}) — is KWin still holding this GPU? \
                     Ensure KWIN_DRM_DEVICES excludes {device_path} and relogin."
                )
            })?;

        Ok(Self {
            card,
            conn,
            crtc,
            mode,
            slots: [slot0, slot1],
            front: 0,
            rotation,
            brightness,
        })
    }

    pub fn present_dirty(&mut self, pixmap: &Pixmap, dirty_rows: &mut [u8]) -> Result<(), String> {
        let back = 1 - self.front;
        let (mw, mh) = self.mode.size();
        let mw = mw as usize;
        let mh = mh as usize;
        let pitch_px = self.slots[back].db.pitch() as usize / 4;
        let rot = self.rotation;
        let scale = (self.brightness as u32).min(100);

        // Write only dirty rows strictly forward into persistently mmap'd WC dumb buffer
        let dst = self.slots[back].as_u32_mut();
        blit_rgba_to_xrgb_dirty(pixmap, dst, dirty_rows, mw, mh, pitch_px, rot, scale);

        // Tear-free vsynced page flip
        let fb = self.slots[back].fb;
        if let Err(e) = self.card.page_flip(self.crtc, fb, PageFlipFlags::EVENT, None) {
            self.card
                .set_crtc(self.crtc, Some(fb), (0, 0), &[self.conn], Some(self.mode))
                .map_err(|e2| format!("page_flip ({e}) and set_crtc ({e2}) failed"))?;
            self.front = back;
            return Ok(());
        }

        // Wait for vsync page-flip completion event (up to 500ms)
        let mut pfd = libc::pollfd {
            fd: self.card.as_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, 500) };
        if rc > 0 {
            if let Ok(events) = self.card.receive_events() {
                for ev in events {
                    if matches!(ev, Event::PageFlip(_)) {
                        break;
                    }
                }
            }
        }
        self.front = back;
        Ok(())
    }

    pub fn blank_and_off(&mut self) {
        let back = 1 - self.front;
        self.slots[back].as_bytes_mut().fill(0);
        let _ = self.card.set_crtc(
            self.crtc,
            Some(self.slots[back].fb),
            (0, 0),
            &[self.conn],
            Some(self.mode),
        );
        self.front = back;
        set_dpms(&self.card, self.conn, 3); // DRM_MODE_DPMS_OFF = 3
    }

    pub fn wake_up(&mut self) -> Result<(), String> {
        set_dpms(&self.card, self.conn, 0); // DRM_MODE_DPMS_ON = 0
        self.card
            .set_crtc(
                self.crtc,
                Some(self.slots[self.front].fb),
                (0, 0),
                &[self.conn],
                Some(self.mode),
            )
            .map_err(|e| format!("wake_up set_crtc failed: {e}"))
    }
}

impl Drop for DrmDisplay {
    fn drop(&mut self) {
        for slot in &self.slots {
            if !slot.map_ptr.is_null() {
                unsafe {
                    libc::munmap(slot.map_ptr as *mut libc::c_void, slot.map_len);
                }
            }
            let _ = self.card.destroy_framebuffer(slot.fb);
        }
    }
}

/// Persistent mmap via DRM_IOCTL_MODE_MAP_DUMB so we never mmap/munmap per frame.
#[repr(C)]
struct DrmModeMapDumb {
    handle: u32,
    pad: u32,
    offset: u64,
}

// _IOWR('d', 0xB3, struct drm_mode_map_dumb) on Linux x86_64
const DRM_IOCTL_MODE_MAP_DUMB: libc::Ioctl = 0xC010_64B3_u32 as libc::Ioctl;

fn create_slot(card: &Card, w: u32, h: u32) -> Result<Slot, String> {
    let db = card
        .create_dumb_buffer((w, h), DrmFourcc::Xrgb8888, 32)
        .map_err(|e| format!("create_dumb_buffer failed: {e}"))?;
    let fb = card
        .add_framebuffer(&db, 24, 32)
        .map_err(|e| format!("add_framebuffer failed: {e}"))?;

    let mut req = DrmModeMapDumb {
        handle: u32::from(db.handle()),
        pad: 0,
        offset: 0,
    };
    let rc = unsafe { libc::ioctl(card.as_fd().as_raw_fd(), DRM_IOCTL_MODE_MAP_DUMB, &mut req) };
    if rc != 0 {
        let _ = card.destroy_framebuffer(fb);
        return Err(format!(
            "DRM_IOCTL_MODE_MAP_DUMB failed: {}",
            std::io::Error::last_os_error()
        ));
    }

    let map_len = (db.pitch() as usize) * (db.size().1 as usize);
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            map_len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            card.as_fd().as_raw_fd(),
            req.offset as libc::off_t,
        )
    };
    if ptr == libc::MAP_FAILED {
        let _ = card.destroy_framebuffer(fb);
        return Err(format!("mmap dumb buffer failed: {}", std::io::Error::last_os_error()));
    }

    let mut slot = Slot {
        db,
        fb,
        map_ptr: ptr as *mut u8,
        map_len,
    };
    slot.as_bytes_mut().fill(0);
    Ok(slot)
}

fn find_crtc(
    card: &Card,
    res: &drm::control::ResourceHandles,
    conn_info: &connector::Info,
) -> Option<crtc::Handle> {
    if let Some(enc_h) = conn_info.current_encoder() {
        if let Ok(enc) = card.get_encoder(enc_h) {
            if let Some(c) = enc.crtc() {
                return Some(c);
            }
        }
    }
    for &enc_h in conn_info.encoders() {
        if let Ok(enc) = card.get_encoder(enc_h) {
            if let Some(c) = res.filter_crtcs(enc.possible_crtcs()).into_iter().next() {
                return Some(c);
            }
        }
    }
    res.crtcs().first().copied()
}

fn set_dpms(card: &Card, conn: connector::Handle, value: u64) {
    let Ok(props) = card.get_properties(conn) else {
        return;
    };
    for &prop_h in props.as_props_and_values().0 {
        if let Ok(info) = card.get_property(prop_h) {
            if info.name().to_str() == Ok("DPMS") {
                let _ = card.set_property(conn, prop_h, value);
                return;
            }
        }
    }
}

/// Fast dirty-row RGBA8 -> XRGB8888 blit with rotation (0/90/180/270) and brightness scaling.
/// Stages each dirty row in L1-cached RAM and writes strictly forward into the WC dumb buffer,
/// decrementing each blitted source row's dirty counter (2 -> 1 -> 0 across both DRM slots).
fn blit_rgba_to_xrgb_dirty(
    src_pm: &Pixmap,
    dst: &mut [u32],
    dirty_rows: &mut [u8],
    mw: usize,
    mh: usize,
    pitch_px: usize,
    rotation: u16,
    brightness_pct: u32,
) {
    let sw = src_pm.width() as usize;
    let sh = src_pm.height() as usize;
    let src = src_pm.data();
    let scale = (brightness_pct * 256 + 50) / 100;

    #[inline(always)]
    fn pack(r: u8, g: u8, b: u8, scale: u32) -> u32 {
        if scale >= 256 {
            ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
        } else {
            let rr = (r as u32 * scale) >> 8;
            let gg = (g as u32 * scale) >> 8;
            let bb = (b as u32 * scale) >> 8;
            (rr << 16) | (gg << 8) | bb
        }
    }

    let mut row_buf = [0u32; 1920];
    let row = &mut row_buf[..mw.min(1920)];

    match rotation {
        180 if sw == mw && sh == mh && mw <= 1920 && dirty_rows.len() >= sh => {
            // Iterate strictly forward in destination (dy = 0..mh), skipping clean rows
            for dy in 0..mh {
                let sy = mh - 1 - dy;
                if dirty_rows[sy] == 0 {
                    continue;
                }
                dirty_rows[sy] -= 1;
                let src_row = &src[sy * sw * 4..(sy + 1) * sw * 4];
                for dx in 0..mw {
                    let i = (mw - 1 - dx) * 4;
                    row[dx] = pack(src_row[i], src_row[i + 1], src_row[i + 2], scale);
                }
                dst[dy * pitch_px..dy * pitch_px + mw].copy_from_slice(row);
            }
        }
        0 if sw == mw && sh == mh && mw <= 1920 && dirty_rows.len() >= sh => {
            for dy in 0..mh {
                if dirty_rows[dy] == 0 {
                    continue;
                }
                dirty_rows[dy] -= 1;
                let src_row = &src[dy * sw * 4..(dy + 1) * sw * 4];
                for dx in 0..mw {
                    let i = dx * 4;
                    row[dx] = pack(src_row[i], src_row[i + 1], src_row[i + 2], scale);
                }
                dst[dy * pitch_px..dy * pitch_px + mw].copy_from_slice(row);
            }
        }
        _ => {
            for d in dirty_rows.iter_mut() {
                if *d > 0 {
                    *d -= 1;
                }
            }
            let cw = sw.min(mw);
            let ch = sh.min(mh);
            for sy in 0..ch {
                for sx in 0..cw {
                    let i = (sy * sw + sx) * 4;
                    let px = pack(src[i], src[i + 1], src[i + 2], scale);
                    let (dx, dy) = match rotation {
                        90 => (mw.saturating_sub(1 + sy), sx),
                        180 => (mw.saturating_sub(1 + sx), mh.saturating_sub(1 + sy)),
                        270 => (sy, mh.saturating_sub(1 + sx)),
                        _ => (sx, sy),
                    };
                    if dx < mw && dy < mh {
                        dst[dy * pitch_px + dx] = px;
                    }
                }
            }
        }
    }
}
