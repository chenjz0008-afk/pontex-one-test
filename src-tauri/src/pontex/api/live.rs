//! 上线用的那把 Key：从客户复制的内容里认出来，以及 Agent 等客户填好。
//!
//! 填 Key 要去一趟控制台，得一两分钟。各家 Agent 等一次工具调用的时间不一样（短的只有一分钟），
//! 所以一次只等一会儿，没等到就请 Agent 接着等；等够几轮还没填，才请用户回去说一声。

use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::super::key::{self, Secret};

/// 一次等多久：比最短的工具超时（一分钟）短。
pub const TURN: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 45 });
/// 最多等几轮，约四分钟。
const TURNS: u8 = 5;
/// 两轮之间隔得比这还久，就是新的一次，重新打开窗口。
const FRESH: Duration = Duration::from_secs(60);
/// 没有 Agent 在等时填好的，记这么久：用户回去说「继续上线」，Agent 来了就能接着做。
const KEPT: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    /// 填好了。
    Saved,
    /// 用户点了「以后再说」或关掉了窗口。
    Later,
    /// 还没填，可以接着等。
    Again,
    /// 等够了，请用户填好后说一声。
    Enough,
}

struct Slot {
    turns: u8,
    /// 正在等的调用有几个：有才能对用户说「Agent 会接着做」。
    waiting: usize,
    left: bool,
    saved: bool,
    at: Instant,
}

impl Slot {
    fn new() -> Self {
        Self { turns: 0, waiting: 0, left: false, saved: false, at: Instant::now() }
    }

    fn stale(&self) -> bool {
        self.waiting == 0 && self.at.elapsed() > if self.saved { KEPT } else { FRESH }
    }
}

/// 等着填 Key 的项目。只在内存里。
#[derive(Default)]
pub struct Desk {
    slots: Mutex<HashMap<String, Slot>>,
    bell: tokio::sync::Notify,
}

/// Agent 中途断开时，等待也要跟着撤掉，不能还说它在等。
struct Seat<'a>(&'a Desk, String);

impl Drop for Seat<'_> {
    fn drop(&mut self) {
        if let Some(slot) = self.0.slots().get_mut(&self.1) {
            slot.waiting = slot.waiting.saturating_sub(1);
            slot.at = Instant::now();
        }
    }
}

impl Desk {
    fn slots(&self) -> std::sync::MutexGuard<'_, HashMap<String, Slot>> {
        self.slots.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 这个项目已经请用户填 Key 了，还没有结果，或者刚填好。
    pub fn asked(&self, id: &str) -> bool {
        self.slots().get(id).is_some_and(|s| !s.stale())
    }

    /// 等一轮。`open` 打开窗口，只在新的一次时叫。
    pub async fn wait(&self, id: &str, open: impl FnOnce()) -> Turn {
        let fresh = {
            let mut slots = self.slots();
            if slots.get(id).is_some_and(Slot::stale) {
                slots.remove(id);
            }
            let fresh = !slots.contains_key(id);
            let slot = slots.entry(id.to_string()).or_insert_with(Slot::new);
            slot.turns = slot.turns.saturating_add(1);
            slot.waiting += 1;
            fresh
        };
        let _seat = Seat(self, id.to_string());
        if fresh {
            open();
        }
        let deadline = tokio::time::Instant::now() + TURN;
        loop {
            // 先登记要听铃再看：看完到开始听之间填好的也不会漏。
            let mut rung = std::pin::pin!(self.bell.notified());
            rung.as_mut().enable();
            {
                let mut slots = self.slots();
                // 别的等待已经收过尾了。
                let Some(slot) = slots.get(id) else { return Turn::Again };
                if slot.saved || slot.left {
                    let turn = if slot.saved { Turn::Saved } else { Turn::Later };
                    // 同时有几个在等时，最后一个走的收尾，大家都听得到。
                    if slot.waiting <= 1 {
                        slots.remove(id);
                    }
                    return turn;
                }
            }
            if tokio::time::timeout_at(deadline, rung).await.is_err() {
                let mut slots = self.slots();
                if slots.get(id).is_some_and(|s| s.turns >= TURNS) {
                    slots.remove(id);
                    return Turn::Enough;
                }
                return Turn::Again;
            }
        }
    }

    /// 填好了。返回这会儿有没有 Agent 在等。
    pub fn saved(&self, id: &str) -> bool {
        let heard = {
            let mut slots = self.slots();
            let slot = slots.entry(id.to_string()).or_insert_with(Slot::new);
            slot.saved = true;
            slot.at = Instant::now();
            slot.waiting > 0
        };
        self.bell.notify_waiters();
        heard
    }

    /// 用户没填就关掉了窗口。
    pub fn later(&self, id: &str) {
        if let Some(slot) = self.slots().get_mut(id) {
            slot.left = true;
            slot.at = Instant::now();
        }
        self.bell.notify_waiters();
    }
}

/// 从复制的内容里认出 Key。管理员发来的多半是一整句话（「Key 是 px-…，收好」），所以在里面找，不要求只有 Key。
/// `name` 是请用户填进控制台的名称：还没复制 Key 就回来的，剪贴板里正是它。
pub fn pick(text: &str, name: &str) -> Result<Secret, &'static str> {
    let text = text.trim();
    if !name.is_empty() && text == name.trim() {
        return Err("KEY_STILL_NAME");
    }
    let word = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    let found: BTreeSet<&str> = text.split(|c: char| !word(c)).filter(|w| w.starts_with("px-") || w.starts_with("pxp-")).collect();
    let keys: Vec<&str> = found.iter().copied().filter(|w| w.starts_with("px-")).collect();
    match keys.as_slice() {
        [] if !found.is_empty() => Err("KEY_IS_ADMIN"),
        [] => Err("KEY_NOT_COPIED"),
        [one] => key::parse(one).map_err(|_| "KEY_CUT"),
        _ => Err("KEY_MANY"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn finds_the_key_people_actually_copy() {
        let ok = |text: &str| pick(text, "ERP 上线用").map(|k| k.expose().to_string());
        for text in ["px-abcdefgh12345", "  px-abcdefgh12345\n", "Key 是 px-abcdefgh12345，请收好。", "PONTEX_API_KEY=\"px-abcdefgh12345\"", "px-abcdefgh12345 px-abcdefgh12345"] {
            assert_eq!(ok(text).as_deref(), Ok("px-abcdefgh12345"), "{text}");
        }
        for (text, why) in [
            ("ERP 上线用", "KEY_STILL_NAME"),
            ("", "KEY_NOT_COPIED"),
            ("你好", "KEY_NOT_COPIED"),
            ("16px-wide", "KEY_NOT_COPIED"),
            ("pxl_0123456789", "KEY_NOT_COPIED"),
            ("pxp-abcdefgh12345", "KEY_IS_ADMIN"),
            ("px-ab", "KEY_CUT"),
            ("px-abcd1234••••", "KEY_CUT_LATER"),
            ("px-aaaaaaaa1 px-bbbbbbbb2", "KEY_MANY"),
        ] {
            // 打码后的样子格式上像一把 Key：交给网关去认。
            let want = if why == "KEY_CUT_LATER" { None } else { Some(why) };
            assert_eq!(pick(text, "ERP 上线用").err(), want, "{text}");
        }
    }

    #[test]
    fn waiting_opens_one_window_and_hears_the_user() {
        tauri::async_runtime::block_on(async {
            let (desk, opened) = (Arc::new(Desk::default()), Arc::new(AtomicUsize::new(0)));
            let go = || {
                let (desk, opened) = (desk.clone(), opened.clone());
                async move { desk.wait("a", || { opened.fetch_add(1, Ordering::SeqCst); }).await }
            };
            // 没填：接着等，窗口只开一次；等够了就停。
            for _ in 1..TURNS {
                assert_eq!(go().await, Turn::Again);
            }
            assert_eq!(go().await, Turn::Enough);
            assert_eq!(opened.load(Ordering::SeqCst), 1);
            // 等够以后才填好：不能说 Agent 会接着做；它再来时直接接上，不再开窗口。
            assert!(!desk.saved("a") && desk.asked("a"));
            assert_eq!(go().await, Turn::Saved);
            assert!(!desk.asked("a") && opened.load(Ordering::SeqCst) == 1);

            // 再来一次：重新开窗口；用户说以后，马上就知道。
            let task = tokio::spawn(go());
            tokio::time::sleep(Duration::from_millis(100)).await;
            desk.later("a");
            assert_eq!(tokio::time::timeout(Duration::from_millis(300), task).await.unwrap().unwrap(), Turn::Later);

            // 填好了：正在等的都马上接着做。
            let (one, two) = (tokio::spawn(go()), tokio::spawn(go()));
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(desk.saved("a"));
            assert_eq!((one.await.unwrap(), two.await.unwrap()), (Turn::Saved, Turn::Saved));
            assert_eq!(opened.load(Ordering::SeqCst), 3);

            // Agent 中途断开：不再算有人在等。
            let task = tokio::spawn(go());
            tokio::time::sleep(Duration::from_millis(100)).await;
            task.abort();
            let _ = task.await;
            assert!(!desk.saved("a"));
        });
    }
}
