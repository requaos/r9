//! Declarative rio startup windows (Contract C).

use crate::error::{DesktopError, ErrorCode};

pub const MAX_STARTUP_WINDOWS: usize = 32;
pub const MAX_STARTUP_COMMAND_BYTES: usize = 256;
pub const MAX_STARTUP_LABEL_BYTES: usize = 64;
pub const MAX_GEOMETRY_OFFSET: i64 = 16384;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GeometryValue {
    Px(i64),
    Text(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupWindow {
    pub command: String,
    pub x: GeometryValue,
    pub y: GeometryValue,
    pub width: GeometryValue,
    pub height: GeometryValue,
    pub label: Option<String>,
    pub workspace: i64,
}

fn fail(path: impl Into<String>, detail: impl Into<String>) -> DesktopError {
    DesktopError {
        code: ErrorCode::StartupWindow,
        path: path.into(),
        detail: detail.into(),
    }
}

fn has_control(s: &str) -> bool {
    s.bytes().any(|b| b < 0x20 || b == 0x7F)
}

fn canonical_digits_ok(digits: &str) -> bool {
    digits == "0"
        || (!digits.is_empty()
            && !digits.starts_with('0')
            && digits.bytes().all(|b| b.is_ascii_digit()))
}

fn parse_offset(rest: &str) -> Option<i64> {
    if rest.is_empty() {
        return Some(0);
    }
    let sign = match rest.as_bytes().first()? {
        b'+' => 1i64,
        b'-' => -1i64,
        _ => return None,
    };
    let digits = &rest[1..];
    if !canonical_digits_ok(digits) {
        return None;
    }
    let magnitude = digits.parse::<i64>().ok()?;
    if magnitude > MAX_GEOMETRY_OFFSET {
        return None;
    }
    Some(sign * magnitude)
}

fn parse_percent(s: &str, allow_zero: bool) -> Option<i64> {
    let digits = s.strip_suffix('%')?;
    if !canonical_digits_ok(digits) || digits.len() > 3 {
        return None;
    }
    let value = digits.parse::<i64>().ok()?;
    if (!allow_zero && value == 0) || !(0..=100).contains(&value) {
        return None;
    }
    Some(value)
}

fn parse_anchor_offset(s: &str, anchors: &[&str]) -> Option<i64> {
    let anchor = anchors.iter().find(|anchor| s.starts_with(**anchor))?;
    parse_offset(&s[anchor.len()..])
}

fn geometry_x_text(s: &str) -> bool {
    parse_percent(s, true).is_some()
        || parse_anchor_offset(s, &["left", "center", "right"]).is_some()
}

fn geometry_y_text(s: &str) -> bool {
    parse_percent(s, true).is_some()
        || parse_anchor_offset(s, &["top", "middle", "bottom"]).is_some()
}

fn geometry_size_text(s: &str) -> bool {
    if let Some(rest) = s.strip_prefix("full") {
        return parse_offset(rest).is_some();
    }
    parse_percent(s, false).is_some()
}

fn validate_axis(v: &GeometryValue, x_axis: bool, path: &str) -> Result<(), DesktopError> {
    match v {
        GeometryValue::Px(n) => {
            if (-MAX_GEOMETRY_OFFSET..=MAX_GEOMETRY_OFFSET).contains(n) {
                Ok(())
            } else {
                Err(fail(
                    path,
                    format!("{n} is outside -{MAX_GEOMETRY_OFFSET}..={MAX_GEOMETRY_OFFSET}"),
                ))
            }
        }
        GeometryValue::Text(s) => {
            let ok = if x_axis { geometry_x_text(s) } else { geometry_y_text(s) };
            if ok {
                Ok(())
            } else {
                Err(fail(
                    path,
                    format!("{s:?} is not a valid {} geometry", if x_axis { "x" } else { "y" }),
                ))
            }
        }
    }
}

fn validate_size(v: &GeometryValue, path: &str) -> Result<(), DesktopError> {
    match v {
        GeometryValue::Px(n) => {
            if (1..=MAX_GEOMETRY_OFFSET).contains(n) {
                Ok(())
            } else {
                Err(fail(path, format!("{n} is outside 1..={MAX_GEOMETRY_OFFSET}")))
            }
        }
        GeometryValue::Text(s) => {
            if geometry_size_text(s) {
                Ok(())
            } else {
                Err(fail(path, format!("{s:?} is not a valid width/height geometry")))
            }
        }
    }
}

/// Contract C validation rows 25+; returns the first failure in order.
pub fn validate_startup_windows(windows: &[StartupWindow]) -> Result<(), DesktopError> {
    if windows.len() > MAX_STARTUP_WINDOWS {
        return Err(DesktopError {
            code: ErrorCode::StartupWindow,
            path: "startupWindows".to_string(),
            detail: format!("{} windows exceeds {MAX_STARTUP_WINDOWS}", windows.len()),
        });
    }
    for (i, w) in windows.iter().enumerate() {
        let at = |field: &str| format!("startupWindows[{i}].{field}");
        if w.command.is_empty()
            || w.command.len() > MAX_STARTUP_COMMAND_BYTES
            || has_control(&w.command)
        {
            return Err(fail(
                at("command"),
                "must be 1..=256 bytes without control bytes",
            ));
        }
        validate_axis(&w.x, true, &at("x"))?;
        validate_axis(&w.y, false, &at("y"))?;
        validate_size(&w.width, &at("width"))?;
        validate_size(&w.height, &at("height"))?;
        if let Some(label) = &w.label {
            if label.is_empty()
                || label.len() > MAX_STARTUP_LABEL_BYTES
                || has_control(label)
            {
                return Err(fail(
                    at("label"),
                    "must be 1..=64 bytes without control bytes",
                ));
            }
        }
        if !(0..=64).contains(&w.workspace) {
            return Err(fail(
                at("workspace"),
                format!("{} is outside 0..=64", w.workspace),
            ));
        }
    }
    Ok(())
}
