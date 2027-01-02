//! The bus as the small program of this package needs it, the one that stays while the app is closed
//! (`stores::remote_control::closed`), and the app's own call that starts it.
//!
//! The television starts a service of a package when somebody calls it. To be called after every
//! power-on, the program leaves an *activity* with the activity manager: `requirements.bootup` is its
//! condition, `persist` keeps it over a power-off, and with `continuous` it stays after it has been
//! met. LG documents the service but not that condition (webOS OSE's source and the G6's
//! `/etc/palm/activitymanager.json` have it), so whether a television takes it is learnt by asking.
//! Waiting for `bootManager` by a `trigger` instead is refused to anybody but root.
use super::ls2::{self, Fail, Registration};
use nj_base::eventlog::log;
use std::ffi::CString;
use std::time::Duration;

/// The method the app and the activity manager call.
const START: &std::ffi::CStr = c"start";
/// How long a call waits for its answer. Nobody waits for the program.
const BUDGET: Duration = Duration::from_secs(5);

fn accepted(reply: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(reply).is_ok_and(|reply| reply["returnValue"] == true)
}

/// Call the service `name`, which starts it. `false`: the call could not be made.
pub fn start(name: &str) -> bool {
    !matches!(ls2::call_once(&format!("luna://{name}/start"), "{}"), Err(Fail::Setup { .. }))
}

/// This program on the bus, under the name that its package gives it.
pub struct Service {
    name: String,
    bus: Registration,
}

impl Service {
    pub fn register(name: String) -> Result<Service, String> {
        let cname = CString::new(name.as_str()).map_err(|_| "no name for the bus")?;
        let bus = ls2::register_as(Some(&cname)).map_err(|fail| fail.to_string())?;
        bus.answer(START).then_some(Service { name, bus }).ok_or_else(|| "the bus took no method".into())
    }

    /// Sleep until somebody calls, or [`Self::waker`] is.
    pub fn wait(&self) {
        self.bus.wait();
    }

    pub fn waker(&self) -> impl Fn() + Send + Sync {
        self.bus.waker()
    }

    /// Be started after every power-on, in place of an earlier wish of the same name. `false`: the
    /// television does not allow it.
    pub fn start_with_the_television(&self) -> bool {
        self.call("luna://com.webos.service.activitymanager/create", &serde_json::json!({
            "activity": {
                "name": self.name,
                "description": "Keep this television in the list of other Jellyfin devices",
                "type": { "foreground": true, "persist": true, "continuous": true },
                "requirements": { "bootup": true },
                "callback": { "method": format!("luna://{}/start", self.name), "params": {} },
            },
            "start": true,
            "replace": true,
        }))
    }

    pub fn do_not_start_with_the_television(&self) {
        self.call("luna://com.webos.service.activitymanager/cancel", &serde_json::json!({ "activityName": self.name }));
    }

    pub fn launch(&self, app_id: &str) -> bool {
        self.call("luna://com.webos.applicationManager/launch", &serde_json::json!({ "id": app_id }))
    }

    /// Start the service `name` under this program's own name.
    pub fn start_other(&self, name: &str) {
        let _ = self.bus.call(&format!("luna://{name}/wake"), "{}", BUDGET);
    }

    fn call(&self, uri: &str, payload: &serde_json::Value) -> bool {
        let reply = self.bus.call(uri, &payload.to_string(), BUDGET);
        let taken = reply.as_ref().is_ok_and(|reply| accepted(reply));
        if !taken {
            let why = match reply {
                Ok(reply) => reply,
                Err(Fail::Timeout) => "no answer".into(),
                Err(Fail::Setup { stage, detail, .. }) => format!("{stage} {detail}"),
            };
            log(&format!("service: {uri} refused: {why}"));
        }
        taken
    }
}
