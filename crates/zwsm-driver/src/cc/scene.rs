//! Central Scene, Scene Activation, Scene Actuator Configuration, Scene Controller
//! Configuration.

use serde_json::{Value, json};
use zwsm_proto::cc::id;
use zwsm_proto::value::{Duration as ZDuration, Metadata, Prop, ValueId};

use super::{Ctx, Rx, SetOptions, SetOutcome, as_bool, as_u8, duration_byte};
use crate::driver::DriverError;

const KEY_ATTRIBUTES: [(i64, &str); 7] = [
    (0, "KeyPressed"),
    (1, "KeyReleased"),
    (2, "KeyHeldDown"),
    (3, "KeyPressed2x"),
    (4, "KeyPressed3x"),
    (5, "KeyPressed4x"),
    (6, "KeyPressed5x"),
];

fn scene_meta(scene: u8) -> Metadata {
    Metadata::read_only_uint8()
        .label(format!("Scene {scene:03}"))
        .states(KEY_ATTRIBUTES)
}

pub fn handle(rx: &Rx<'_>, cmd: u8, p: &[u8]) {
    match (rx.cc, cmd) {
        // Central Scene Notification: sequence, slow refresh and key attribute, scene.
        (id::CENTRAL_SCENE, 0x03) => {
            if p.len() < 3 {
                return;
            }
            let (seq, attr, scene) = (p[0], p[1] & 0x07, p[2]);
            // A repeated sequence number is a retransmission: drop it.
            if rx.internal("lastSequence").and_then(|v| v.as_u64()) == Some(u64::from(seq)) {
                return;
            }
            rx.store_internal("lastSequence", json!(seq));
            rx.notify(
                rx.vid_key("scene", Prop::owned(format!("{scene:03}"))),
                json!(attr),
                Some(scene_meta(scene)),
            );
        }
        // Central Scene Supported Report.
        (id::CENTRAL_SCENE, 0x02) => {
            let count = p.first().copied().unwrap_or(0);
            rx.store_internal("sceneCount", json!(count));
            rx.store_internal(
                "supportsSlowRefresh",
                json!(p.get(1).is_some_and(|f| f & 0x80 != 0)),
            );
            for scene in 1..=count {
                rx.d.define_value(
                    rx.meta.node,
                    rx.vid_key("scene", Prop::owned(format!("{scene:03}"))),
                    scene_meta(scene),
                );
            }
        }
        // Central Scene Configuration Report.
        (id::CENTRAL_SCENE, 0x06) => {
            let slow = p.first().is_some_and(|f| f & 0x80 != 0);
            rx.update(
                rx.vid("slowRefresh"),
                json!(slow),
                Some(Metadata::boolean().label("Send held down notifications at a slow rate")),
            );
        }
        // Scene Activation Set from a controller node: an event.
        (id::SCENE_ACTIVATION, 0x01) => {
            if let Some(scene) = p.first() {
                rx.notify(
                    rx.vid("sceneId"),
                    json!(scene),
                    Some(
                        Metadata::uint8()
                            .range(1.0, 255.0)
                            .label("Scene ID")
                            .change_options(&["transitionDuration"]),
                    ),
                );
                if let Some(d) = p.get(1) {
                    rx.update(
                        rx.vid("dimmingDuration"),
                        ZDuration::from_report(*d).as_json(),
                        Some(Metadata::duration().label("Dimming duration")),
                    );
                }
            }
        }
        // Scene Actuator Configuration Report: scene, level, dimming.
        (id::SCENE_ACTUATOR_CONF, 0x03) => {
            if p.len() < 3 || p[0] == 0 {
                return;
            }
            let s = p[0];
            rx.update(
                rx.vid_key("level", u32::from(s)),
                json!(p[1]),
                Some(
                    Metadata::uint8()
                        .label(format!("Level ({s})"))
                        .change_options(&["transitionDuration"]),
                ),
            );
            rx.update(
                rx.vid_key("dimmingDuration", u32::from(s)),
                ZDuration::from_report(p[2]).as_json(),
                Some(Metadata::duration().label(format!("Dimming duration ({s})"))),
            );
        }
        // Scene Controller Configuration Report: group, scene, dimming.
        (id::SCENE_CONTROLLER_CONF, 0x03) => {
            if p.len() < 3 {
                return;
            }
            let g = p[0];
            rx.update(
                rx.vid_key("sceneId", u32::from(g)),
                json!(p[1]),
                Some(
                    Metadata::uint8()
                        .label(format!("Associated Scene ID ({g})"))
                        .change_options(&["transitionDuration"]),
                ),
            );
            rx.update(
                rx.vid_key("dimmingDuration", u32::from(g)),
                ZDuration::from_report(p[2]).as_json(),
                Some(Metadata::duration().label(format!("Dimming duration ({g})"))),
            );
        }
        _ => {}
    }
}

pub async fn interview(c: &Ctx<'_>) -> Result<(), DriverError> {
    match c.cc {
        id::CENTRAL_SCENE => {
            c.get(vec![0x5B, 0x01], 0x02).await?;
            if c.version() >= 3 {
                c.define(
                    c.vid("slowRefresh"),
                    Metadata::boolean().label("Send held down notifications at a slow rate"),
                );
                let _ = c.get(vec![0x5B, 0x05], 0x06).await;
            }
            Ok(())
        }
        id::SCENE_ACTIVATION => {
            c.define(
                c.vid("sceneId"),
                Metadata::uint8()
                    .range(1.0, 255.0)
                    .label("Scene ID")
                    .change_options(&["transitionDuration"]),
            );
            c.define(
                c.vid("dimmingDuration"),
                Metadata::duration().label("Dimming duration"),
            );
            Ok(())
        }
        id::SCENE_CONTROLLER_CONF => refresh(c).await,
        _ => Ok(()),
    }
}

pub async fn refresh(c: &Ctx<'_>) -> Result<(), DriverError> {
    match c.cc {
        id::CENTRAL_SCENE if c.version() >= 3 => c.get(vec![0x5B, 0x05], 0x06).await.map(|_| ()),
        id::SCENE_CONTROLLER_CONF => {
            let groups: Vec<u8> = c.d.association_groups(c.node, c.ep).keys().copied().collect();
            for g in groups {
                let target = g;
                let _ = c
                    .get_where(vec![0x2D, 0x02, g], 0x03, move |p| p.first() == Some(&target))
                    .await;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub async fn set(
    c: &Ctx<'_>,
    vid: &ValueId,
    value: &Value,
    opts: &SetOptions,
) -> Result<SetOutcome, DriverError> {
    let key = vid.property_key.as_ref().and_then(Prop::as_num).map(|k| k as u8);
    match (c.cc, vid.property.as_str(), key) {
        (id::CENTRAL_SCENE, Some("slowRefresh"), _) => {
            let on = as_bool(value).ok_or_else(|| DriverError::InvalidArgument("true or false".into()))?;
            let sent = c.set(vec![0x5B, 0x04, if on { 0x80 } else { 0x00 }]).await?;
            let _ = c.get(vec![0x5B, 0x05], 0x06).await;
            Ok(SetOutcome::from_sent(&sent))
        }
        (id::SCENE_ACTIVATION, Some("sceneId"), _) => {
            let scene = as_u8(value)
                .filter(|s| *s >= 1)
                .ok_or_else(|| DriverError::InvalidArgument("a scene 1–255".into()))?;
            let dimming = c
                .value(&c.vid("dimmingDuration"))
                .and_then(|v| ZDuration::from_json(&v))
                .map(|d| d.to_set_byte())
                .unwrap_or(duration_byte(opts));
            let sent = c.set(vec![0x2B, 0x01, scene, dimming]).await?;
            Ok(SetOutcome::from_sent(&sent))
        }
        (id::SCENE_ACTIVATION, Some("dimmingDuration"), _) => {
            let d = ZDuration::from_json(value)
                .ok_or_else(|| DriverError::InvalidArgument("a duration".into()))?;
            c.update(vid.clone(), d.as_json(), None);
            Ok(SetOutcome::Success)
        }
        (id::SCENE_ACTUATOR_CONF, Some("level"), Some(scene)) => {
            let level = as_u8(value).ok_or_else(|| DriverError::InvalidArgument("a level".into()))?;
            let sent = c
                .set(vec![0x2C, 0x01, scene, duration_byte(opts), 0x80, level])
                .await?;
            let s = scene;
            let _ = c
                .get_where(vec![0x2C, 0x02, scene], 0x03, move |p| p.first() == Some(&s))
                .await;
            Ok(SetOutcome::from_sent(&sent))
        }
        (id::SCENE_CONTROLLER_CONF, Some("sceneId"), Some(group)) => {
            let scene = as_u8(value).ok_or_else(|| DriverError::InvalidArgument("a scene 0–255".into()))?;
            let sent = c.set(vec![0x2D, 0x01, group, scene, duration_byte(opts)]).await?;
            let g = group;
            let _ = c
                .get_where(vec![0x2D, 0x02, group], 0x03, move |p| p.first() == Some(&g))
                .await;
            Ok(SetOutcome::from_sent(&sent))
        }
        _ => Err(DriverError::InvalidArgument(format!(
            "{} cannot be set",
            vid.short()
        ))),
    }
}
