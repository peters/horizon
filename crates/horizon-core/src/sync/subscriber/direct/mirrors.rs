//! Keep direct desktop pictures and input outside the hub subscriptions and persistent outbox.
use std::collections::HashMap;
use std::sync::{Arc, Weak};
use std::time::Instant;

use horizon_sync_protocol::{
    ClientInputPayload, DEFAULT_DEVICE_ACTION_TTL_MS, DeviceAction, DevicePanelMeta, DeviceRole, DeviceWatchTarget,
    MAX_DEVICE_WATCH_TARGETS, is_direct_desktop_id, validate_sync_id,
};

use super::super::{
    SyncSubscriber, WeakDeviceMirrorHandle, clamp_device_watch_targets, enqueue_mem, live_device_handles,
};
use super::{
    PanelKey, Phase, SharedSub, SubscriberMem, SyncDeviceMirrorHandle, Wakes, board_changed, finish, notify,
    remote_device_meta,
};

impl SyncSubscriber {
    pub fn set_device_watches(&self, targets: Vec<DeviceWatchTarget>) {
        let mut desired = HashMap::new();
        let relay = targets
            .into_iter()
            .filter(|target| {
                if !is_direct_desktop_id(&target.panel_id) {
                    return true;
                }
                if validate_sync_id(&target.node_id, "node_id").is_ok() && desired.len() < MAX_DEVICE_WATCH_TARGETS {
                    desired
                        .entry((target.node_id.clone(), target.panel_id.clone()))
                        .or_insert(target.max_fps.clamp(1, 60));
                }
                false
            })
            .collect();
        let clean = clamp_device_watch_targets(relay);
        let mut st = self.0.lock();
        if st.device_watches == clean && st.direct.desired == desired {
            return;
        }
        if st.device_watches != clean {
            st.device_watches = clean;
            st.device_watches_dirty = true;
        }
        let mut wakes = Vec::new();
        if st.direct.desired != desired {
            let state = &mut st.direct;
            state.owner = Arc::downgrade(&self.0);
            state.attempted.retain(|key| desired.contains_key(key));
            for (key, fps) in &desired {
                if state.desired.get(key) != Some(fps)
                    && let Some(grant) = state.active.get(key)
                    && let Phase::Viewing(viewer) = &grant.phase
                {
                    viewer.set_fps(*fps);
                }
            }
            state.desired = desired;
            wakes = board_changed(&mut st);
        }
        self.0.wake(st);
        notify(wakes);
    }

    pub fn register_device_mirror(&self, node_id: &str, panel_id: &str, handle: &SyncDeviceMirrorHandle) {
        if horizon_sync_protocol::is_attended_desktop_id(panel_id) {
            handle.set_action_sink(None);
            reset(handle);
            handle.frame_slot().notify_waker();
            return;
        }
        let key = (node_id.to_string(), panel_id.to_string());
        let target = key.clone();
        let direct = is_direct_desktop_id(panel_id);
        if direct {
            handle.mark_direct();
        }
        let sh = Arc::clone(&self.0);
        let source = handle.downgrade();
        handle.set_action_sink(Some(Arc::new(move |action| {
            if direct {
                return send_action(&sh, &target, &source, &action);
            }
            let payload = ClientInputPayload::DeviceAction(action);
            enqueue_mem(&sh, (&target.0, &target.1), payload, DEFAULT_DEVICE_ACTION_TTL_MS).is_ok()
        })));
        let desktop = horizon_sync_protocol::is_desktop_stream_panel(panel_id);
        if desktop {
            handle.frame_slot().clear();
        }
        let mut st = self.0.lock();
        let mut meta = st
            .core
            .3
            .as_ref()
            .and_then(|b| remote_device_meta(b, node_id, panel_id));
        if desktop {
            let live = !direct && st.core.0 && st.live_board_session.is_some();
            handle.bind_desktop_stream(meta.take().filter(|_| live).unwrap_or_default());
        }
        let slot = st.device_mirrors.entry(key).or_default();
        slot.retain(|w| w.strong_count() > 0 && !w.matches(handle));
        slot.push(handle.downgrade());
        if direct {
            st.direct.dirty = st.direct.enabled;
            self.0.wake(st);
        } else {
            drop(st);
            if let Some(m) = meta {
                handle.apply_synced_meta(m);
            }
        }
    }

    pub fn unregister_device_mirror(&self, node_id: &str, panel_id: &str, handle: &SyncDeviceMirrorHandle) {
        handle.set_action_sink(None);
        let mut st = self.0.lock();
        let key = (node_id.to_string(), panel_id.to_string());
        let direct = is_direct_desktop_id(panel_id);
        let mut wakes = Vec::new();
        if let Some(slot) = st.device_mirrors.get_mut(&key) {
            slot.retain(|w| w.strong_count() > 0 && !w.matches(handle));
            if slot.is_empty() {
                st.device_mirrors.remove(&key);
                if direct {
                    finish(&mut st, &key, true, &mut wakes);
                    st.direct.attempted.remove(&key);
                }
            }
        }
        if direct {
            reset(handle);
            self.0.wake(st);
            handle.frame_slot().notify_waker();
        }
    }
}

fn reset(handle: &SyncDeviceMirrorHandle) {
    handle.bind_desktop_stream(DevicePanelMeta::default());
    let _ = handle.frame_slot().clear_silent();
}

pub(super) fn clear(mem: &mut SubscriberMem, key: &PanelKey, wakes: &mut Wakes) {
    if let Some(slot) = mem.device_mirrors.get_mut(key) {
        for handle in live_device_handles(slot) {
            reset(&handle);
            wakes.push(handle);
        }
    }
}

pub(super) fn use_take_over(mem: &mut SubscriberMem, key: &PanelKey) -> bool {
    let mut used = false;
    if let Some(slot) = mem.device_mirrors.get_mut(key) {
        // Read each handle: one request serves all mirrors of the panel.
        for handle in live_device_handles(slot) {
            used |= handle.use_take_over();
        }
    }
    used
}

pub(super) fn end_view(mem: &mut SubscriberMem, key: &PanelKey, viewer: Option<&str>) {
    if let Some(slot) = mem.device_mirrors.get_mut(key) {
        for handle in live_device_handles(slot) {
            handle.end_direct_view(viewer);
        }
    }
}

fn send_action(shared: &SharedSub, key: &PanelKey, source: &WeakDeviceMirrorHandle, action: &DeviceAction) -> bool {
    let Some(handle) = SyncDeviceMirrorHandle::from_weak(source) else {
        return false;
    };
    let mem = shared.lock();
    if !mem.core.0
        || mem.granted_role != Some(DeviceRole::Full)
        || !mem
            .device_mirrors
            .get(key)
            .is_some_and(|handles| handles.iter().any(|w| w.matches(&handle)))
        || !handle.can_interact()
    {
        return false;
    }
    mem.direct.active.get(key).is_some_and(|g| {
        g.control && !g.ended(Instant::now()) && matches!(&g.phase,Phase::Viewing(viewer) if viewer.send_action(action))
    })
}

type FrameSink = Arc<dyn Fn(u32, u32, Vec<u8>) -> bool + Send + Sync>;

pub(super) fn sink(owner: Weak<SharedSub>, key: PanelKey, id: u64) -> FrameSink {
    Arc::new(move |width, height, rgba| {
        let Some(shared) = owner.upgrade() else {
            return false;
        };
        let handles = shared
            .lock()
            .device_mirrors
            .get_mut(&key)
            .map(live_device_handles)
            .unwrap_or_default();
        let mut handles = handles.into_iter().peekable();
        let mut pixels = rgba;
        let mut stored = false;
        while let Some(handle) = handles.next() {
            // The common single-mirror path transfers the decoder buffer without a copy.
            let data = if handles.peek().is_some() {
                pixels.clone()
            } else {
                std::mem::take(&mut pixels)
            };
            let mem = shared.lock();
            let Some(grant) = mem
                .direct
                .active
                .get(&key)
                .filter(|g| g.id == id && !g.ended(Instant::now()) && matches!(g.phase, Phase::Viewing(_)))
            else {
                return false;
            };
            if !mem
                .device_mirrors
                .get(&key)
                .is_some_and(|hs| hs.iter().any(|w| w.matches(&handle)))
            {
                continue;
            }
            let first_or_resized = handle.frame_slot().latest_dims() != Some((width, height));
            if !handle.frame_slot().stage_rgba(width, height, data) {
                return false;
            }
            if first_or_resized {
                let mut meta = grant.meta.clone();
                meta.framebuffer_width = width;
                meta.framebuffer_height = height;
                meta.desktop_control = grant.control;
                meta.view_only = !grant.control;
                handle.bind_desktop_stream(meta);
            }
            drop(mem);
            handle.frame_slot().notify_waker();
            stored = true;
        }
        stored
    })
}
