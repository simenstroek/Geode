//! The frame cap by power state: on the charger, on battery, in battery saver, and lower when the device runs hot
//! ("Power" in docs/android-plan.md). A still view draws nothing whatever the cap.

use std::time::{Duration, Instant};

pub(crate) const CAPS: [u32; 3] = [30, 60, 90];

/// The states, in the order of `Power::caps`.
pub(crate) const STATES: [&str; 3] = ["On charger", "On battery", "Battery saver"];

const DEFAULTS: [u32; 3] = [90, 60, 30];

/// The cap while the device is hot.
pub(crate) const HOT_CAP: u32 = 30;

/// What the device says.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Reading {
    plugged: bool,
    saver: bool,
    /// PowerManager.THERMAL_STATUS_: 0 none, 1 light, 2 moderate, up to 6.
    thermal: i32,
}

pub(crate) struct Power {
    pub(crate) caps: [u32; 3],
    now: Reading,
    read: Option<Instant>,
}

impl Default for Power {
    fn default() -> Self {
        Power { caps: DEFAULTS, now: Reading { plugged: true, saver: false, thermal: 0 }, read: None }
    }
}

impl Power {
    /// Asks the device again if the last answer is 5 s old. Only called by frames drawn anyway: it never causes one.
    pub(crate) fn poll(&mut self) {
        if self.read.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) {
            return;
        }
        let first = self.read.is_none();
        self.read = Some(Instant::now());
        if let Some(now) = read_device()
            && (first || now != self.now)
        {
            self.now = now;
            crate::timed!("power: {now:?}, {} fps at most", self.cap());
        }
    }

    /// The next frame asks again (the app came back: the charger or battery saver may have changed).
    pub(crate) fn stale(&mut self) {
        self.read = None;
    }

    /// Index into `STATES` and `caps`. Battery saver counts even on the charger.
    pub(crate) fn state(&self) -> usize {
        if self.now.saver {
            2
        } else if self.now.plugged {
            0
        } else {
            1
        }
    }

    /// Moderate or worse.
    pub(crate) fn hot(&self) -> bool {
        self.now.thermal >= 2
    }

    pub(crate) fn cap(&self) -> u32 {
        let chosen = self.caps[self.state()];
        if self.hot() { chosen.min(HOT_CAP) } else { chosen }
    }
}

/// The three caps as saved ("90 60 30"); anything else gives the defaults.
pub(crate) fn parse_caps(saved: &str) -> [u32; 3] {
    let caps: Vec<u32> = saved.split_whitespace().filter_map(|s| s.parse().ok()).filter(|c| CAPS.contains(c)).collect();
    caps.try_into().unwrap_or(DEFAULTS)
}

#[cfg(not(target_os = "android"))]
fn read_device() -> Option<Reading> {
    None
}

/// None of these needs a permission.
#[cfg(target_os = "android")]
fn read_device() -> Option<Reading> {
    use jni::{jni_sig, jni_str, objects::JObject};
    let app = crate::ANDROID_APP.get()?;
    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr() as _) };
    let asked = vm.attach_current_thread(|env| -> jni::errors::Result<Reading> {
        let activity = unsafe { JObject::from_raw(env, app.activity_as_ptr() as _) };
        // The battery's state is a "sticky" broadcast: registering no receiver just returns the last one. Plugged, not
        // charging: a full or protected battery on the charger does not charge.
        let action = env.new_string("android.intent.action.BATTERY_CHANGED")?;
        let filter = env.new_object(jni_str!("android/content/IntentFilter"), jni_sig!("(Ljava/lang/String;)V"), &[(&action).into()])?;
        let battery = env.call_method(&activity, jni_str!("registerReceiver"), jni_sig!("(Landroid/content/BroadcastReceiver;Landroid/content/IntentFilter;)Landroid/content/Intent;"), &[(&JObject::null()).into(), (&filter).into()])?.l()?;
        let extra = env.new_string("plugged")?;
        let plugged = env.call_method(&battery, jni_str!("getIntExtra"), jni_sig!("(Ljava/lang/String;I)I"), &[(&extra).into(), 0.into()])?.i()? != 0;
        let name = env.new_string("power")?;
        let manager = env.call_method(&activity, jni_str!("getSystemService"), jni_sig!("(Ljava/lang/String;)Ljava/lang/Object;"), &[(&name).into()])?.l()?;
        let saver = env.call_method(&manager, jni_str!("isPowerSaveMode"), jni_sig!("()Z"), &[])?.z()?;
        let thermal = env.call_method(&manager, jni_str!("getCurrentThermalStatus"), jni_sig!("()I"), &[]).and_then(|v| v.i());
        // Before Android 10 there is no such method: the exception must not stay pending.
        if thermal.is_err() {
            env.exception_clear();
        }
        Ok(Reading { plugged, saver, thermal: thermal.unwrap_or(0) })
    });
    asked.map_err(|e| log::error!("power state: {e}")).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(plugged: bool, saver: bool, thermal: i32, caps: [u32; 3]) -> (usize, u32) {
        let p = Power { caps, now: Reading { plugged, saver, thermal }, read: None };
        (p.state(), p.cap())
    }

    #[test]
    fn the_cap_follows_the_power_state_and_heat_only_lowers_it() {
        assert_eq!(at(true, false, 0, DEFAULTS), (0, 90));
        assert_eq!(at(false, false, 0, DEFAULTS), (1, 60));
        assert_eq!(at(false, true, 0, DEFAULTS), (2, 30));
        assert_eq!(at(true, true, 0, DEFAULTS), (2, 30));
        // Light heat changes nothing; moderate and worse cap at 30.
        assert_eq!(at(true, false, 1, DEFAULTS), (0, 90));
        for thermal in 2..=6 {
            assert_eq!(at(true, false, thermal, DEFAULTS), (0, 30));
        }
        assert_eq!(at(false, true, 3, [90, 60, 90]), (2, 30));
    }

    #[test]
    fn saved_caps_read_back_and_anything_else_is_the_default() {
        assert_eq!(parse_caps("60 30 30"), [60, 30, 30]);
        // The single number an earlier version saved, nothing, and nonsense.
        for bad in ["30", "", "90 60", "90 60 45", "a b c"] {
            assert_eq!(parse_caps(bad), DEFAULTS, "{bad}");
        }
    }
}
