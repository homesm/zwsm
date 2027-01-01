//! Configuration: a node's parameters. Version 3 and later nodes describe their parameters
//! (range, format, name, description); older ones are read and written by number.

use serde_json::{Value, json};
use zwsm_proto::cc::id;
use zwsm_proto::value::{Metadata, ValueId, parse_signed, parse_unsigned};

use super::{Ctx, Rx, SetOptions, SetOutcome, as_i64};
use crate::driver::{Driver, DriverError};
use crate::tx::SendOptions;

/// Parameters described at most per node (the interview stops there).
const MAX_PARAMS: usize = 400;
/// A parameter's name or description is kept up to this many bytes.
const MAX_TEXT: usize = 512;

/// A parameter's format (Configuration Properties).
fn format_name(f: u8) -> &'static str {
    match f {
        0 => "signed integer",
        1 => "unsigned integer",
        2 => "enumerated",
        3 => "bit field",
        _ => "unknown",
    }
}

fn read_value(format: u8, b: &[u8]) -> Option<i64> {
    if format == 0 {
        parse_signed(b)
    } else {
        parse_unsigned(b).map(|v| v as i64)
    }
}

pub fn handle(rx: &Rx<'_>, cmd: u8, p: &[u8]) {
    // Descriptions come as the interview asks for them; any other names a parameter nobody
    // asked for.
    if matches!(cmd, 0x0B | 0x0D | 0x0F) && !rx.d.with_node(rx.meta.node, |n| n.interviewing).unwrap_or(false)
    {
        return;
    }
    match cmd {
        // Configuration Report: parameter, size, value (signed unless described otherwise).
        0x06 => {
            if p.len() < 2 {
                return;
            }
            let param = u32::from(p[0]);
            let size = (p[1] & 0x07) as usize;
            let Some(bytes) = p.get(2..2 + size) else { return };
            let vid = ValueId::new(id::CONFIGURATION, rx.meta.endpoint, param);
            let format =
                rx.d.with_node(rx.meta.node, |n| n.metadata(&vid).and_then(|m| m.format))
                    .flatten()
                    .unwrap_or(0);
            let Some(v) = read_value(format, bytes) else {
                return;
            };
            let meta =
                rx.d.with_node(rx.meta.node, |n| n.metadata(&vid).is_none())
                    .unwrap_or(true)
                    .then(|| {
                        let mut m = Metadata::number().label(format!("Param {param}"));
                        m.value_size = Some(size as u8);
                        m.format = Some(0);
                        let (min, max) = range(0, size as u8);
                        m.range(min, max)
                    });
            rx.update(vid, json!(v), meta);
        }
        // Configuration Properties Report: parameter (2), format and size, min, max, default,
        // next parameter (2), v4 flags.
        0x0F => {
            if p.len() < 3 {
                return;
            }
            let param = u16::from_be_bytes([p[0], p[1]]);
            let format = (p[2] >> 3) & 0x07;
            let size = (p[2] & 0x07) as usize;
            if size == 0 {
                return;
            }
            let at = |i: usize| p.get(3 + i * size..3 + (i + 1) * size);
            let min = at(0).and_then(|b| read_value(format, b));
            let max = at(1).and_then(|b| read_value(format, b));
            let default = at(2).and_then(|b| read_value(format, b));
            let flags = p.get(3 + 3 * size + 2).copied();
            let vid = ValueId::new(id::CONFIGURATION, rx.meta.endpoint, u32::from(param));
            let existing =
                rx.d.with_node(rx.meta.node, |n| n.metadata(&vid).cloned())
                    .flatten();
            let mut m = existing.unwrap_or_else(|| Metadata::number().label(format!("Param {param}")));
            m.value_type = zwsm_proto::value::ValueType::Number;
            m.min = min.map(|v| v as f64);
            m.max = max.map(|v| v as f64);
            m.default = default.map(|v| json!(v));
            m.value_size = Some(size as u8);
            m.format = Some(format);
            if let Some(f) = flags {
                m.writeable = f & 0x04 == 0;
                m.readable = true;
                m.is_advanced = Some(f & 0x02 != 0);
                m.requires_re_inclusion = Some(f & 0x01 != 0);
            }
            if format == 2
                && m.states.is_empty()
                && let (Some(lo), Some(hi)) = (min, max)
                && hi - lo < 32
            {
                m.states = (lo..=hi)
                    .map(|v| (v, std::borrow::Cow::Owned(v.to_string())))
                    .collect();
            }
            m.description = m.description.or_else(|| {
                Some(std::borrow::Cow::Owned(format!(
                    "{} parameter",
                    format_name(format)
                )))
            });
            rx.d.define_value(rx.meta.node, vid, m);
        }
        // Name Report / Info Report: parameter (2), reports to follow, text.
        0x0B | 0x0D => {
            if p.len() < 3 {
                return;
            }
            let param = u16::from_be_bytes([p[0], p[1]]);
            let text = String::from_utf8_lossy(&p[3..]).to_string();
            let vid = ValueId::new(id::CONFIGURATION, rx.meta.endpoint, u32::from(param));
            let existing =
                rx.d.with_node(rx.meta.node, |n| n.metadata(&vid).cloned())
                    .flatten();
            let mut m = existing.unwrap_or_else(|| Metadata::number().label(format!("Param {param}")));
            // Texts of several reports are joined, of one parameter at a time.
            let key = if cmd == 0x0B { "nameParts" } else { "infoParts" };
            let mut parts = rx
                .internal(key)
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            let of = param.to_string();
            parts.retain(|k, _| *k == of);
            let entry = parts.entry(of).or_insert(json!(""));
            let mut joined = format!("{}{}", entry.as_str().unwrap_or(""), text);
            if joined.len() > MAX_TEXT {
                let mut end = MAX_TEXT;
                while !joined.is_char_boundary(end) {
                    end -= 1;
                }
                joined.truncate(end);
            }
            *entry = json!(joined.clone());
            if p[2] == 0 {
                parts.remove(&param.to_string());
                if cmd == 0x0B {
                    m.label = Some(std::borrow::Cow::Owned(joined));
                } else {
                    m.description = Some(std::borrow::Cow::Owned(joined));
                }
                rx.d.define_value(rx.meta.node, vid, m);
            }
            rx.store_internal(key, Value::Object(parts));
        }
        _ => {}
    }
}

fn range(format: u8, size: u8) -> (f64, f64) {
    let bits = u32::from(size) * 8;
    if format == 0 {
        let half = 1i64 << (bits - 1);
        (-(half as f64), (half - 1) as f64)
    } else {
        (0.0, ((1u64 << bits) - 1) as f64)
    }
}

pub async fn interview(c: &Ctx<'_>) -> Result<(), DriverError> {
    if c.version() < 3 {
        return Ok(());
    }
    // Walk the parameters: Properties Get of 0 names the first one, each names the next.
    let mut param: u16 = 0;
    let mut seen = 0usize;
    loop {
        let target = param.to_be_bytes();
        let p = c
            .get_where(vec![0x70, 0x0E, target[0], target[1]], 0x0F, move |p| {
                p.get(..2) == Some(&target[..])
            })
            .await?;
        let size = (p.get(2).copied().unwrap_or(0) & 0x07) as usize;
        let next_at = 3 + 3 * size;
        let next = p
            .get(next_at..next_at + 2)
            .map(|b| u16::from_be_bytes([b[0], b[1]]))
            .unwrap_or(0);
        if param != 0 && size > 0 {
            for get in [0x0Au8, 0x0C] {
                let t = target;
                // Name and info may take several reports (the handler joins them); wait for the
                // last one, whose "reports to follow" is 0.
                let _ = c
                    .get_where(vec![0x70, get, t[0], t[1]], get + 1, move |p| {
                        p.get(..2) == Some(&t[..]) && p.get(2) == Some(&0)
                    })
                    .await;
            }
            let _ = c
                .get_where(vec![0x70, 0x05, param as u8], 0x06, move |p| {
                    p.first() == Some(&(param as u8))
                })
                .await;
        }
        seen += 1;
        if next == 0 || next <= param || seen >= MAX_PARAMS {
            break;
        }
        param = next;
    }
    Ok(())
}

pub async fn refresh(c: &Ctx<'_>) -> Result<(), DriverError> {
    let params: Vec<u32> =
        c.d.with_node(c.node, |n| {
            n.values
                .keys()
                .filter(|v| {
                    v.command_class == id::CONFIGURATION && v.endpoint == c.ep && v.property_key.is_none()
                })
                .filter_map(|v| v.property.as_num())
                .collect()
        })
        .unwrap_or_default();
    for p in params.into_iter().filter(|p| *p <= 255) {
        let target = p as u8;
        let _ = c
            .get_where(vec![0x70, 0x05, target], 0x06, move |r| {
                r.first() == Some(&target)
            })
            .await;
    }
    Ok(())
}

pub async fn set(
    c: &Ctx<'_>,
    vid: &ValueId,
    value: &Value,
    _opts: &SetOptions,
) -> Result<SetOutcome, DriverError> {
    let param = vid
        .property
        .as_num()
        .ok_or_else(|| DriverError::InvalidArgument("a parameter number".into()))?;
    let v = as_i64(value).ok_or_else(|| DriverError::InvalidArgument("a number".into()))?;
    let meta = c.d.with_node(c.node, |n| n.metadata(vid).cloned()).flatten();
    let size = meta.as_ref().and_then(|m| m.value_size).unwrap_or(0);
    if size == 0 {
        return Err(DriverError::InvalidArgument(format!(
            "the size of parameter {param} is unknown; read it first or give its size"
        )));
    }
    c.d.set_config_param(c.node, c.ep, param as u16, v, size).await
}

impl Driver {
    /// Reads a configuration parameter by number.
    pub async fn get_config_param(&self, node: u16, ep: u8, param: u16) -> Result<Option<i64>, DriverError> {
        if param > 255 {
            return Err(DriverError::InvalidArgument(
                "parameters above 255 need Configuration version 3 bulk access".into(),
            ));
        }
        let target = param as u8;
        let (_, p) = self
            .request_matching(
                node,
                ep,
                vec![0x70, 0x05, target],
                id::CONFIGURATION,
                Box::new(move |c, p| c == 0x06 && p.first() == Some(&target)),
                SendOptions::default(),
            )
            .await?;
        let size = (p.get(1).copied().unwrap_or(0) & 0x07) as usize;
        Ok(p.get(2..2 + size).and_then(parse_signed))
    }

    /// Writes a configuration parameter with the given size (1, 2 or 4 bytes) and reads it back.
    pub async fn set_config_param(
        &self,
        node: u16,
        ep: u8,
        param: u16,
        value: i64,
        size: u8,
    ) -> Result<SetOutcome, DriverError> {
        if !matches!(size, 1 | 2 | 4) {
            return Err(DriverError::InvalidArgument("the size is 1, 2 or 4 bytes".into()));
        }
        if param > 255 {
            return Err(DriverError::InvalidArgument(
                "parameters above 255 need Configuration version 3 bulk access".into(),
            ));
        }
        let bytes = match size {
            1 => vec![value as u8],
            2 => (value as u16).to_be_bytes().to_vec(),
            _ => (value as u32).to_be_bytes().to_vec(),
        };
        let mut cmd = vec![0x70, 0x04, param as u8, size];
        cmd.extend(bytes);
        let sent = self.send(node, ep, cmd, SendOptions::supervised()).await?;
        let _ = self.get_config_param(node, ep, param).await;
        Ok(SetOutcome::from_sent(&sent))
    }

    /// Resets a parameter to its default (by setting the default flag).
    pub async fn reset_config_param(&self, node: u16, ep: u8, param: u8) -> Result<(), DriverError> {
        self.send(
            node,
            ep,
            vec![0x70, 0x04, param, 0x80 | 0x01, 0x00],
            SendOptions::supervised(),
        )
        .await?;
        let _ = self.get_config_param(node, ep, u16::from(param)).await;
        Ok(())
    }
}
