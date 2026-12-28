//! Игровые серверы: адрес, запуск игры сразу на сервер и что из лога игры понятно
//! о том, на каком сервере сейчас игрок.
//!
//! Адрес приходит от другого человека (приглашение, статус друга) и уходит в
//! аргументы игры, поэтому разбирается строго: ничего, что начинается с «-» или
//! содержит пробелы, сюда не попадает.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

/// Порт Minecraft по умолчанию: в адресе его не пишем.
pub const DEFAULT_PORT: u16 = 25565;

/// Адрес сервера: `mc.example.org`, `1.2.3.4:25570`, `[::1]:25565`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerAddr {
    host: String,
    /// `None` — порт по умолчанию (тогда игра ещё и ищет SRV-запись).
    port: Option<u16>,
}

impl ServerAddr {
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if s.is_empty() || s.len() > 255 {
            return None;
        }
        let (host, port) = if let Some(rest) = s.strip_prefix('[') {
            let (ip, tail) = rest.split_once(']')?;
            ip.parse::<Ipv6Addr>().ok()?;
            let port = match tail {
                "" => None,
                t => Some(t.strip_prefix(':')?),
            };
            (format!("[{ip}]"), port)
        } else {
            let (host, port) = match s.split_once(':') {
                Some((h, p)) => (h, Some(p)),
                None => (s, None),
            };
            let ok = host.starts_with(|c: char| c.is_ascii_alphanumeric())
                && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
            if !ok {
                return None;
            }
            (host.to_string(), port)
        };
        let port = match port {
            None => None,
            Some(p) if p.bytes().all(|b| b.is_ascii_digit()) => Some(p.parse::<u16>().ok().filter(|p| *p != 0)?),
            Some(_) => return None,
        };
        Some(Self { host, port: port.filter(|p| *p != DEFAULT_PORT) })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// Порт, если он не по умолчанию.
    pub fn port(&self) -> Option<u16> {
        self.port
    }

    /// Адрес этого же компьютера: другу он бесполезен.
    pub fn is_local(&self) -> bool {
        let host = self.host.trim_start_matches('[').trim_end_matches(']').trim_end_matches('.');
        host.eq_ignore_ascii_case("localhost")
            || host.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
            || host.parse::<Ipv6Addr>().is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified())
    }
}

impl fmt::Display for ServerAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.port {
            Some(p) => write!(f, "{}:{p}", self.host),
            None => f.write_str(&self.host),
        }
    }
}

/// Что изменилось с сервером, судя по строке лога.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerEvent {
    /// Игра подключается к серверу.
    Joined(ServerAddr),
    /// Игрок больше не на сервере.
    Left,
}

/// Разбирает строку вывода игры (XML log4j или обычный текст у старых версий).
///
/// Ванильная игра не пишет в лог выход на главный экран по кнопке, поэтому
/// [`ServerEvent::Left`] приходит не всегда: при отключении со стороны сервера,
/// одиночной игре, выходе из игры и (на NeoForge) выходе в меню.
pub fn event_from_log(line: &str) -> Option<ServerEvent> {
    let msg = message(line)?;
    if let Some(rest) = msg.strip_prefix("Connecting to ") {
        // «Connecting to host, 25565»
        let (host, port) = rest.rsplit_once(", ")?;
        let port: u16 = port.trim().parse().ok()?;
        let host = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.to_string() };
        return ServerAddr::parse(&format!("{host}:{port}")).map(ServerEvent::Joined);
    }
    let left = msg == "Stopping!"
        || msg == "Unloading synced configs from server"
        || [
            "Client disconnected with reason",
            "Couldn't connect to server",
            "Disconnected from server",
            "Starting integrated minecraft server",
        ]
        .iter()
        .any(|p| msg.starts_with(p));
    left.then_some(ServerEvent::Left)
}

/// Текст сообщения. Только начало сообщения: чат («[CHAT] …») и продолжения
/// многострочных записей не должны выглядеть как события игры.
fn message(line: &str) -> Option<&str> {
    let line = line.trim();
    if let Some(rest) = line.strip_prefix("<log4j:Message><![CDATA[") {
        return Some(rest.trim_end_matches("]]></log4j:Message>"));
    }
    if !line.starts_with('[') {
        return None;
    }
    line.split_once("]: ").map(|(_, m)| m)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(s: &str) -> ServerAddr {
        ServerAddr::parse(s).unwrap()
    }

    #[test]
    fn parses_addresses() {
        assert_eq!(addr(" mc.example.org ").to_string(), "mc.example.org");
        assert_eq!(addr("mc.example.org:25565").to_string(), "mc.example.org");
        assert_eq!(addr("1.2.3.4:25570").to_string(), "1.2.3.4:25570");
        assert_eq!(addr("1.2.3.4:25570").port(), Some(25570));
        assert_eq!(addr("[2001:db8::1]:25570").to_string(), "[2001:db8::1]:25570");
    }

    #[test]
    fn rejects_hostile_addresses() {
        for bad in [
            "",
            "-Xmx1G",
            "--server",
            "a b",
            "host/path",
            "host:0",
            "host:99999",
            "host:+80",
            "host:",
            "::1",
            "[not-ip]",
            "[::1]x",
            "мой.рф",
            &"a".repeat(256),
        ] {
            assert_eq!(ServerAddr::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn local_addresses() {
        for s in ["localhost", "LocalHost:25570", "127.0.0.1", "0.0.0.0", "[::1]"] {
            assert!(addr(s).is_local(), "{s}");
        }
        for s in ["192.168.1.5", "example.org", "localhost.example.org"] {
            assert!(!addr(s).is_local(), "{s}");
        }
    }

    #[test]
    fn reads_game_log() {
        let xml = |m: &str| format!("\t\t<log4j:Message><![CDATA[{m}]]></log4j:Message>");
        let joined = |s: &str| Some(ServerEvent::Joined(addr(s)));
        assert_eq!(event_from_log(&xml("Connecting to wap.tun.ply.gg, 25565")), joined("wap.tun.ply.gg"));
        assert_eq!(event_from_log(&xml("Connecting to a.aternos.me, 14781")), joined("a.aternos.me:14781"));
        assert_eq!(event_from_log("[21:43:10] [Render thread/INFO]: Connecting to ::1, 25565"), joined("[::1]"));
        for m in [
            "Stopping!",
            "Client disconnected with reason: Timed out",
            "Starting integrated minecraft server version 1.21.4",
            "Unloading synced configs from server",
        ] {
            assert_eq!(event_from_log(&xml(m)), Some(ServerEvent::Left), "{m}");
        }
        // Чат и чужие строки событиями не считаются.
        assert_eq!(event_from_log(&xml("[System] [CHAT] <x> Connecting to evil.com, 25565")), None);
        assert_eq!(event_from_log(&xml("<x> Stopping!")), None);
        assert_eq!(event_from_log("[12:00:00] [Render thread/INFO]: [CHAT] y]: Stopping!"), None);
        assert_eq!(event_from_log("Connecting to evil.com, 25565"), None);
        assert_eq!(event_from_log(&xml("Connecting to database, soon")), None);
        assert_eq!(event_from_log(&xml("Stopping worker threads")), None);
    }
}
