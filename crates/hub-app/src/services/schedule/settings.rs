//! When the two daily slots run. Each organization sets its own (TEAM-55).

use hub_core::schedule::{parse_time, parse_zone, ScheduleSettings};
use hub_core::Id;
use rusqlite::Connection;
use serde_json::json;

use crate::app::{get_org_setting, set_org_setting, Tx};
use crate::auth::AuthUser;
use crate::error::{ApiError, ApiResult};
use crate::services::audit;

const SETTING: &str = "schedule";

/// The settings in force in the organization: what an administrator saved, or the defaults.
pub fn settings(connection: &Connection, org_id: Id) -> ApiResult<ScheduleSettings> {
    Ok(get_org_setting(connection, org_id, SETTING)?.unwrap_or_default())
}

fn time(text: &str, which: &str) -> ApiResult<String> {
    parse_time(text)
        .map(|time| time.format("%H:%M").to_string())
        .ok_or_else(|| ApiError::bad_request(format!("The {which} time has to be written as hours and minutes, like 10:00")))
}

/// Saves the settings of the owner's organization, and tells open pages. Times come back as "HH:MM".
pub fn save_settings(tx: &Tx, user: &AuthUser, wanted: &ScheduleSettings) -> ApiResult<ScheduleSettings> {
    user.require_owner()?;

    let timezone = wanted.timezone.trim();

    if parse_zone(timezone).is_none() {
        return Err(ApiError::bad_request(format!("\"{timezone}\" is not a time zone; write its IANA name, like Europe/Warsaw")));
    }

    let saved = ScheduleSettings {
        morning: time(&wanted.morning, "morning")?,
        afternoon: time(&wanted.afternoon, "afternoon")?,
        timezone: timezone.to_string(),
        weekdays_only: wanted.weekdays_only,
    };

    if saved.morning >= saved.afternoon {
        return Err(ApiError::bad_request("The morning run has to come before the afternoon one"));
    }

    let before = audit::Snapshot::take(tx, user.org, SETTING)?;
    set_org_setting(tx, user.org, SETTING, &saved)?;
    audit::settings_changed(tx, &tx.actor, user.org, before)?;
    tx.emit_in(user.org, "schedule.settings", None, json!({ "timezone": saved.timezone }))?;

    Ok(saved)
}
