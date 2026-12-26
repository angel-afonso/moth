//! What a program tells the terminal about itself: notifications (OSC 9 and OSC 777) and its
//! status (OSC 7501, the Program Status Protocol: working, blocked waiting for you, done…).
//!
//! Any program can print these, also a server over SSH or a file sent to the screen, so
//! nothing here is trusted: texts are only shown, never run, and the notifications they lead
//! to are limited (see [`NoticeLimit`]).

use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

use base64::{Engine as _, prelude::BASE64_STANDARD};

/// The longest sequence taken, as OSC 7501 asks.
const MAX_SEQUENCE: usize = 4096;
const MAX_NOTICE_TITLE: usize = 100;
const MAX_NOTICE_BODY: usize = 300;
const MAX_MSG: usize = 2048;
const MAX_TITLE: usize = 192;
const MAX_APP: usize = 32;
const MAX_ID: usize = 128;
const MAX_ID_SEGMENT: usize = 32;
const MAX_ID_DEPTH: usize = 8;
const MAX_RECORDS: usize = 256;

/// The reply to a program that asks whether OSC 7501 is supported.
pub const STATUS_SUPPORT: &str =
    "\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";

#[derive(Clone, Debug, PartialEq)]
pub enum Signal {
    /// OSC 9 or OSC 777: show this.
    Notify {
        title: Option<String>,
        body: String,
    },
    Status(Report),
    /// OSC 7501 with `?`: is the protocol supported?
    StatusQuery,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
}

/// What a blocked program waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Permission,
    Question,
    Auth,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Report {
    Set {
        /// Empty for the program itself; `build/test` is a part of `build`.
        id: String,
        record: Record,
    },
    /// Forgets a record and the ones under it; all of them without an id.
    Clear { id: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub state: State,
    pub kind: Option<Kind>,
    pub app: Option<String>,
    pub title: Option<String>,
    pub msg: Option<String>,
}

/// Something to tell the user if they aren't looking at the terminal.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    /// Who says it; `None` when the program didn't give a name.
    pub title: Option<String>,
    pub body: String,
}

/// The signal in an OSC payload, if it's one of these.
pub fn parse(payload: &[u8]) -> Option<Signal> {
    if payload.len() > MAX_SEQUENCE {
        return None;
    }
    let (code, rest) = std::str::from_utf8(payload).ok()?.split_once(';')?;
    match code {
        "9" => {
            // ConEmu's sequences share the number: `9;4;1;50` is a progress bar.
            let number = rest.split(';').next().unwrap_or_default();
            if !number.is_empty()
                && number.bytes().all(|b| b.is_ascii_digit())
                && (rest.len() > number.len() || number == "4")
            {
                return None;
            }
            notify(None, rest)
        }
        "777" => {
            let (title, body) = rest.strip_prefix("notify;")?.split_once(';')?;
            notify(Some(title), body)
        }
        "7501" if rest == "?" => Some(Signal::StatusQuery),
        "7501" => parse_report(rest).map(Signal::Status),
        _ => None,
    }
}

fn notify(title: Option<&str>, body: &str) -> Option<Signal> {
    let title = title
        .map(|title| clean(title, MAX_NOTICE_TITLE))
        .filter(|title| !title.is_empty());
    let body = clean(body, MAX_NOTICE_BODY);
    if body.is_empty() && title.is_none() {
        return None;
    }
    Some(Signal::Notify { title, body })
}

/// One line without control characters, cut to `max` characters.
fn clean(text: &str, max: usize) -> String {
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().take(max - 1).collect::<String>() + "…"
}

/// `key=value` pairs separated by `:`. Unknown keys and values are skipped; a report over a
/// limit or with control characters in its texts is dropped whole.
fn parse_report(text: &str) -> Option<Report> {
    let pairs: HashMap<&str, &str> = text
        .split(':')
        .filter_map(|pair| pair.split_once('='))
        .collect();
    let id = pairs.get("id").copied().unwrap_or_default();
    if !id.is_empty() && !valid_id(id) {
        return None;
    }
    let state = match *pairs.get("state")? {
        "clear" => return Some(Report::Clear { id: id.into() }),
        "idle" => State::Idle,
        "working" => State::Working,
        "done" => State::Done,
        "blocked" => State::Blocked,
        "error" => State::Error,
        _ => return None,
    };
    let kind = match pairs.get("kind").copied() {
        Some("permission") => Some(Kind::Permission),
        Some("question") => Some(Kind::Question),
        Some("auth") => Some(Kind::Auth),
        _ => None,
    };
    let app = match pairs.get("app") {
        Some(app) if app.len() > MAX_APP || app.chars().any(char::is_control) => return None,
        app => app.filter(|app| !app.is_empty()).map(|app| app.to_string()),
    };
    // The outer `None` drops the report; the inner one is a text that isn't there.
    let text = |key: &str, max: usize| -> Option<Option<String>> {
        let Some(encoded) = pairs.get(key) else {
            return Some(None);
        };
        let text = String::from_utf8(BASE64_STANDARD.decode(encoded).ok()?).ok()?;
        if text.len() > max || text.chars().any(char::is_control) {
            return None;
        }
        Some(Some(text).filter(|text| !text.trim().is_empty()))
    };
    Some(Report::Set {
        id: id.into(),
        record: Record {
            state,
            kind: kind.filter(|_| state == State::Blocked),
            app,
            title: text("title", MAX_TITLE)?,
            msg: text("msg", MAX_MSG)?,
        },
    })
}

fn valid_id(id: &str) -> bool {
    id.len() <= MAX_ID
        && id.split('/').count() <= MAX_ID_DEPTH
        && id.split('/').all(|segment| {
            (1..=MAX_ID_SEGMENT).contains(&segment.len())
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.+-".contains(&b))
        })
}

/// Whether `id` is `parent` or is under it. Everything is under the program itself (`""`).
fn is_under(id: &str, parent: &str) -> bool {
    parent.is_empty()
        || id
            .strip_prefix(parent)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// The status of the programs in a terminal.
#[derive(Default)]
pub struct ProgramStatus {
    /// With the order of the last update, to drop the oldest when there are too many.
    records: HashMap<String, (u64, Record)>,
    updates: u64,
}

impl ProgramStatus {
    /// Takes a report, and returns what's worth telling the user: that a program started
    /// waiting for them, or that it finished or failed. The end of only a part of a program (an
    /// id with a `/`) isn't.
    pub fn apply(&mut self, report: Report) -> Option<Notice> {
        let (id, record) = match report {
            Report::Clear { id } => {
                self.records.retain(|other, _| !is_under(other, &id));
                return None;
            }
            Report::Set { id, record } => (id, record),
        };
        let previous = self.records.get(&id).map(|(_, record)| record);
        let news = match record.state {
            State::Blocked => previous.is_none_or(|previous| {
                (previous.state, previous.kind, &previous.msg)
                    != (record.state, record.kind, &record.msg)
            }),
            State::Done | State::Error => {
                !id.contains('/') && previous.is_none_or(|previous| previous.state != record.state)
            }
            State::Idle | State::Working => false,
        };
        let notice = news.then(|| Notice {
            title: record.title.clone().or_else(|| self.app(&id, &record)),
            body: record
                .msg
                .clone()
                .unwrap_or_else(|| default_message(&record).to_string()),
        });
        let notice = notice.map(|notice| Notice {
            title: notice.title.map(|title| clean(&title, MAX_NOTICE_TITLE)),
            body: clean(&notice.body, MAX_NOTICE_BODY),
        });
        self.updates += 1;
        self.records.insert(id, (self.updates, record));
        if self.records.len() > MAX_RECORDS
            && let Some(oldest) = self
                .records
                .iter()
                .min_by_key(|(_, (update, _))| *update)
                .map(|(id, _)| id.clone())
        {
            self.records.remove(&oldest);
        }
        notice
    }

    /// The record's program, or the nearest one above that says it.
    fn app(&self, id: &str, record: &Record) -> Option<String> {
        if record.app.is_some() {
            return record.app.clone();
        }
        let mut id = id;
        while !id.is_empty() {
            id = id.rsplit_once('/').map_or("", |(parent, _)| parent);
            if let Some(app) = self.records.get(id).and_then(|(_, r)| r.app.clone()) {
                return Some(app);
            }
        }
        None
    }

    /// The shell is back at its prompt: what was running isn't anymore.
    pub fn program_ended(&mut self) {
        self.records
            .retain(|_, (_, record)| matches!(record.state, State::Done | State::Error));
    }

    /// Whether some program waits for the user.
    pub fn is_blocked(&self) -> bool {
        self.records
            .values()
            .any(|(_, record)| record.state == State::Blocked)
    }
}

fn default_message(record: &Record) -> &'static str {
    match (record.state, record.kind) {
        (State::Blocked, Some(Kind::Permission)) => "Needs your permission",
        (State::Blocked, Some(Kind::Question)) => "Has a question for you",
        (State::Blocked, Some(Kind::Auth)) => "Needs you to sign in",
        (State::Error, _) => "Stopped with an error",
        (State::Done, _) => "Finished",
        _ => "Is waiting for you",
    }
}

/// Keeps a program from flooding the desktop with notifications: at most [`Self::MAX`] every
/// [`Self::WINDOW`] for each terminal.
#[derive(Default)]
pub struct NoticeLimit {
    sent: VecDeque<Instant>,
}

impl NoticeLimit {
    const MAX: usize = 5;
    const WINDOW: Duration = Duration::from_secs(30);
    /// Programs that notify often ring the bell too: one that comes this soon after a
    /// notification says the same.
    const SAME_EVENT: Duration = Duration::from_secs(3);

    /// Whether a notification can be sent at `now`; if so, it counts as sent.
    pub fn allow(&mut self, is_bell: bool, now: Instant) -> bool {
        while self
            .sent
            .front()
            .is_some_and(|sent| now.duration_since(*sent) >= Self::WINDOW)
        {
            self.sent.pop_front();
        }
        let repeated = is_bell
            && self
                .sent
                .back()
                .is_some_and(|sent| now.duration_since(*sent) < Self::SAME_EVENT);
        if repeated || self.sent.len() >= Self::MAX {
            return false;
        }
        self.sent.push_back(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notify(title: Option<&str>, body: &str) -> Option<Signal> {
        Some(Signal::Notify {
            title: title.map(Into::into),
            body: body.into(),
        })
    }

    fn apply(status: &mut ProgramStatus, report: &str) -> Option<(Option<String>, String)> {
        match parse(format!("7501;{report}").as_bytes()) {
            Some(Signal::Status(report)) => status.apply(report).map(|n| (n.title, n.body)),
            other => panic!("{report}: {other:?}"),
        }
    }

    #[test]
    fn reads_notifications() {
        assert_eq!(parse(b"9;Build done"), notify(None, "Build done"));
        assert_eq!(parse(b"9;3 tests failed"), notify(None, "3 tests failed"));
        assert_eq!(
            parse(b"777;notify;Claude;Needs you; now"),
            notify(Some("Claude"), "Needs you; now")
        );
        assert_eq!(parse(b"9;a\nb\x1b"), notify(None, "a b"));
        // ConEmu's progress bar and folder, and other uses of 777.
        for other in ["9;4;1;50", "9;4", "9;9;C:\\", "9;", "777;precmd", "8;;x"] {
            assert_eq!(parse(other.as_bytes()), None, "{other}");
        }
        let Some(Signal::Notify { body, .. }) = parse(format!("9;{}", "ñ".repeat(900)).as_bytes())
        else {
            panic!()
        };
        assert_eq!(body.chars().count(), MAX_NOTICE_BODY);
    }

    #[test]
    fn reads_status_reports() {
        assert_eq!(parse(b"7501;?"), Some(Signal::StatusQuery));
        assert_eq!(
            parse(b"7501;state=blocked:kind=permission:id=a/b:app=claude:msg=UnVuIGxzPw==:new=1"),
            Some(Signal::Status(Report::Set {
                id: "a/b".into(),
                record: Record {
                    state: State::Blocked,
                    kind: Some(Kind::Permission),
                    app: Some("claude".into()),
                    title: None,
                    msg: Some("Run ls?".into()),
                },
            }))
        );
        for bad in [
            "app=make",
            "state=paused",
            "state=done:id=a//b",
            "state=done:id=a b",
            // Not base64, and a line break in the text.
            "state=done:msg=***",
            "state=done:msg=YQpi",
        ] {
            assert_eq!(parse(format!("7501;{bad}").as_bytes()), None, "{bad}");
        }
        let long = format!("7501;state=done:x={}", "a".repeat(MAX_SEQUENCE));
        assert_eq!(parse(long.as_bytes()), None);
    }

    #[test]
    fn tells_when_a_program_waits_or_ends_once() {
        let mut status = ProgramStatus::default();
        assert_eq!(apply(&mut status, "state=working:app=claude"), None);
        let blocked = "state=blocked:kind=permission:app=claude";
        assert_eq!(
            apply(&mut status, blocked),
            Some((Some("claude".into()), "Needs your permission".into()))
        );
        assert!(status.is_blocked());
        // The same again isn't news; another question is.
        assert_eq!(apply(&mut status, blocked), None);
        assert!(apply(&mut status, "state=blocked:kind=question:app=claude").is_some());
        assert_eq!(apply(&mut status, "state=working:app=claude"), None);
        assert!(!status.is_blocked());
        assert_eq!(
            apply(&mut status, "state=done:app=claude"),
            Some((Some("claude".into()), "Finished".into()))
        );
        assert_eq!(apply(&mut status, "state=done:app=claude"), None);
    }

    #[test]
    fn parts_of_a_program_only_tell_when_they_wait() {
        let mut status = ProgramStatus::default();
        apply(&mut status, "state=working:app=make:id=build");
        assert_eq!(apply(&mut status, "state=done:id=build/docs"), None);
        assert_eq!(
            apply(&mut status, "state=blocked:id=build/sign"),
            Some((Some("make".into()), "Is waiting for you".into()))
        );
        // `building` isn't under `build`.
        apply(&mut status, "state=blocked:id=building");
        apply(&mut status, "state=clear:id=build");
        assert!(status.is_blocked());
        assert_eq!(status.records.len(), 1);
        apply(&mut status, "state=clear");
        assert!(status.records.is_empty());
    }

    #[test]
    fn the_prompt_ends_what_was_running() {
        let mut status = ProgramStatus::default();
        apply(&mut status, "state=blocked:id=a");
        apply(&mut status, "state=working:id=b");
        apply(&mut status, "state=done:id=c");
        status.program_ended();
        assert_eq!(status.records.keys().collect::<Vec<_>>(), ["c"]);
    }

    #[test]
    fn keeps_a_limited_number_of_records() {
        let mut status = ProgramStatus::default();
        for i in 0..MAX_RECORDS + 10 {
            apply(&mut status, &format!("state=working:id=r{i}"));
        }
        assert_eq!(status.records.len(), MAX_RECORDS);
        assert!(!status.records.contains_key("r0"));
    }

    #[test]
    fn limits_notifications() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut limit = NoticeLimit::default();
        assert!(limit.allow(false, at(0)));
        assert!(!limit.allow(true, at(1)));
        assert!(limit.allow(true, at(4)));
        for secs in 5..8 {
            assert!(limit.allow(false, at(secs)));
        }
        assert!(!limit.allow(false, at(8)));
        assert!(limit.allow(false, at(31)));
    }
}
