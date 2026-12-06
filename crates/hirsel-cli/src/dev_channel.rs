//! Loopback-only `/__hirsel_dev` browser live-reload and diagnostic overlay channel.
use super::{CONTROL_POLL, stopped};
use serde_json::json;
use std::{
    collections::VecDeque,
    io::{self, Write},
    net::{SocketAddr, TcpStream},
    sync::{Arc, Condvar, Mutex},
    time::Instant,
};

const MAX_EVENTS: usize = 64;
const KEEPALIVE_SECONDS: u64 = 15;
pub(super) const SCRIPT_PATH: &str = "/__hirsel_dev/client.js";
pub(super) const EVENTS_PATH: &str = "/__hirsel_dev/events";
const INJECT_TAG: &[u8] = b"<script src=\"/__hirsel_dev/client.js\"></script>";

pub(super) const CLIENT_JS: &str = r#"(function () {
  if (window.__hirselDevConnected) return;
  window.__hirselDevConnected = true;

  var OVERLAY_ID = '__hirsel_dev_error';
  var TOAST_ID = '__hirsel_dev_toast';
  var toastTimer = null;

  function removeOverlay() {
    var existing = document.getElementById(OVERLAY_ID);
    if (existing) existing.remove();
  }

  function showOverlay(info) {
    if (!info || info.cleared) {
      removeOverlay();
      return;
    }
    removeOverlay();
    var root = document.createElement('div');
    root.id = OVERLAY_ID;
    root.setAttribute('role', 'alert');
    root.style.cssText =
      'position:fixed;inset:0;z-index:2147483647;background:rgba(15,18,24,0.88);' +
      'color:#f4f4f5;font:14px/1.5 ui-monospace,SFMono-Regular,Menlo,monospace;' +
      'display:flex;align-items:flex-start;justify-content:center;padding:3rem 1.5rem;overflow:auto;';

    var card = document.createElement('div');
    card.style.cssText =
      'max-width:44rem;width:100%;background:#181b22;border:1px solid #ef4444;' +
      'border-radius:8px;padding:1.25rem 1.5rem;box-shadow:0 20px 50px rgba(0,0,0,0.5);';

    var header = document.createElement('div');
    header.style.cssText = 'display:flex;justify-content:space-between;align-items:center;gap:1rem;';

    var title = document.createElement('strong');
    title.style.cssText = 'color:#f87171;font-size:15px;';
    title.textContent = info.rule ? 'Hirsel ' + info.rule : 'Hirsel build error';

    var close = document.createElement('button');
    close.type = 'button';
    close.textContent = 'Dismiss';
    close.style.cssText =
      'background:#272b36;color:#e4e4e7;border:1px solid #3f4556;border-radius:4px;' +
      'padding:0.25rem 0.6rem;cursor:pointer;font:inherit;';
    close.onclick = removeOverlay;

    header.appendChild(title);
    header.appendChild(close);
    card.appendChild(header);

    if (info.summary) {
      var summary = document.createElement('p');
      summary.style.cssText = 'margin:0.75rem 0 0;color:#fafafa;white-space:pre-wrap;';
      summary.textContent = info.summary;
      card.appendChild(summary);
    }

    var loc = formatLocation(info);
    if (loc) {
      var site = document.createElement('div');
      site.style.cssText = 'margin-top:0.75rem;color:#93c5fd;user-select:all;';
      site.textContent = loc;
      card.appendChild(site);
    }

    root.appendChild(card);
    (document.body || document.documentElement).appendChild(root);
  }

  function formatLocation(info) {
    var parts = [];
    if (info.file) parts.push(info.file);
    if (info.line != null) parts.push(String(info.line));
    if (info.column != null) parts.push(String(info.column));
    return parts.join(':');
  }

  function showToast(info) {
    var el = document.getElementById(TOAST_ID);
    if (!el) {
      el = document.createElement('div');
      el.id = TOAST_ID;
      el.style.cssText =
        'position:fixed;right:1rem;bottom:1rem;z-index:2147483646;' +
        'background:rgba(24,27,34,0.92);color:#e4e4e7;border:1px solid #3f4556;' +
        'border-radius:6px;padding:0.4rem 0.75rem;font:12px/1.4 ui-monospace,monospace;' +
        'pointer-events:none;transition:opacity 0.25s ease;';
      (document.body || document.documentElement).appendChild(el);
    }
    var text = 'gen ' + info.generation;
    if (typeof info.ms === 'number') text += ' \u00b7 ' + info.ms + ' ms';
    el.textContent = text;
    el.style.opacity = '1';
    if (toastTimer) clearTimeout(toastTimer);
    toastTimer = setTimeout(function () {
      if (el) el.style.opacity = '0';
    }, 1800);
  }

  function swapCss(paths) {
    var stamp = String(Date.now());
    var links = document.querySelectorAll('link[rel="stylesheet"]');
    for (var i = 0; i < links.length; i++) {
      var link = links[i];
      var href = link.getAttribute('href');
      if (!href) continue;
      var url;
      try {
        url = new URL(href, location.href);
      } catch (_) {
        continue;
      }
      if (url.origin !== location.origin) continue;
      if (Array.isArray(paths) && paths.length > 0) {
        var matched = paths.some(function (p) {
          return url.pathname === p || url.pathname.endsWith('/' + p) || p.endsWith(url.pathname);
        });
        if (!matched) continue;
      }
      url.searchParams.set('_hirsel_css', stamp);
      link.setAttribute('href', url.pathname + url.search + url.hash);
    }
  }

  function parse(raw) {
    try {
      return JSON.parse(raw);
    } catch (_) {
      return {};
    }
  }

  var source = new EventSource('/__hirsel_dev/events');
  source.addEventListener('css', function (ev) {
    var data = parse(ev.data);
    swapCss(data.paths);
  });
  source.addEventListener('schema-changed', function (ev) {
    window.dispatchEvent(new CustomEvent('hirsel:schema-changed', { detail: parse(ev.data) }));
  });
  source.addEventListener('reload', function () {
    removeOverlay();
    location.reload();
  });
  source.addEventListener('error', function (ev) {
    if (typeof ev.data === 'string' && ev.data.length > 0) {
      showOverlay(parse(ev.data));
    }
  });
  source.addEventListener('activated', function (ev) {
    removeOverlay();
    showToast(parse(ev.data));
  });
})();
"#;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DevEvent {
    pub(super) event: &'static str,
    pub(super) data: String,
}

#[derive(Default)]
struct ChannelState {
    next_seq: u64,
    events: VecDeque<(u64, DevEvent)>,
    current_error: Option<DevEvent>,
}

#[derive(Clone, Default)]
pub(super) struct DevChannel {
    inner: Arc<(Mutex<ChannelState>, Condvar)>,
}

impl DevChannel {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn should_inject(local_addr: SocketAddr, no_reload: bool) -> bool {
        !no_reload && local_addr.ip().is_loopback()
    }

    fn push(&self, event: &'static str, data: String) {
        let (lock, wake) = &*self.inner;
        let mut state = lock.lock().unwrap();
        let seq = state.next_seq;
        state.next_seq += 1;
        if state.events.len() == MAX_EVENTS {
            state.events.pop_front();
        }
        state.events.push_back((seq, DevEvent { event, data }));
        wake.notify_all();
    }

    pub(super) fn emit_css(&self, paths: &[String]) {
        self.push("css", json!({ "paths": paths }).to_string());
    }

    pub(super) fn emit_reload(&self, reason: &str, generation: Option<u64>) {
        self.clear_error_state();
        self.push(
            "reload",
            json!({ "reason": reason, "generation": generation }).to_string(),
        );
    }

    pub(super) fn emit_schema_changed(&self, generation: u64) {
        self.push(
            "schema-changed",
            json!({ "generation": generation }).to_string(),
        );
    }

    pub(super) fn emit_error(
        &self,
        rule: Option<&str>,
        summary: &str,
        file: Option<&str>,
        line: Option<usize>,
        column: Option<usize>,
    ) {
        let payload = json!({
            "rule": rule,
            "summary": summary,
            "file": file,
            "line": line,
            "column": column,
        })
        .to_string();
        let (lock, wake) = &*self.inner;
        let mut state = lock.lock().unwrap();
        let ev = DevEvent {
            event: "error",
            data: payload,
        };
        state.current_error = Some(ev.clone());
        let seq = state.next_seq;
        state.next_seq += 1;
        if state.events.len() == MAX_EVENTS {
            state.events.pop_front();
        }
        state.events.push_back((seq, ev));
        wake.notify_all();
    }

    fn clear_error_state(&self) -> bool {
        let (lock, _) = &*self.inner;
        lock.lock().unwrap().current_error.take().is_some()
    }

    pub(super) fn clear_error(&self) {
        if self.clear_error_state() {
            self.push("error", json!({ "cleared": true }).to_string());
        }
    }

    pub(super) fn emit_activated(&self, generation: u64, ms: u64) {
        self.clear_error_state();
        self.push(
            "activated",
            json!({ "generation": generation, "ms": ms }).to_string(),
        );
    }

    pub(super) fn wake_all(&self) {
        let (_, wake) = &*self.inner;
        wake.notify_all();
    }

    pub(super) fn serve_script(stream: &mut TcpStream, head_only: bool) -> io::Result<()> {
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nConnection: close\r\nCache-Control: no-store\r\nContent-Type: text/javascript; charset=utf-8\r\nContent-Length: {}\r\n\r\n",
            CLIENT_JS.len()
        )?;
        if !head_only {
            stream.write_all(CLIENT_JS.as_bytes())?;
        }
        stream.flush()
    }

    pub(super) fn serve_events(&self, stream: &mut TcpStream) -> io::Result<()> {
        let (mut cursor, sticky_error) = {
            let (lock, _) = &*self.inner;
            let state = lock.lock().unwrap();
            (state.next_seq, state.current_error.clone())
        };
        stream.write_all(
            b"HTTP/1.1 200 OK\r\nConnection: close\r\nCache-Control: no-cache\r\nContent-Type: text/event-stream\r\n\r\nretry: 50\n: connected\n\n",
        )?;
        if let Some(err) = sticky_error {
            write_sse(stream, &err)?;
        }
        stream.flush()?;

        let (lock, wake) = &*self.inner;
        let mut last_write = Instant::now();
        while !stopped() {
            if peer_closed(stream) {
                break;
            }
            let batch: Vec<DevEvent> = {
                let mut state = lock.lock().unwrap();
                let available = state.next_seq > cursor;
                if !available {
                    let (guard, _) = wake.wait_timeout(state, CONTROL_POLL).unwrap();
                    state = guard;
                }
                if stopped() {
                    break;
                }
                let mut items = Vec::new();
                for (seq, ev) in &state.events {
                    if *seq >= cursor {
                        items.push(ev.clone());
                    }
                }
                cursor = state.next_seq;
                items
            };
            if !batch.is_empty() {
                for ev in &batch {
                    write_sse(stream, ev)?;
                }
                stream.flush()?;
                last_write = Instant::now();
            } else if last_write.elapsed().as_secs() >= KEEPALIVE_SECONDS {
                stream.write_all(b": keepalive\n\n")?;
                stream.flush()?;
                last_write = Instant::now();
            }
        }
        Ok(())
    }
}

pub(super) fn peer_closed(stream: &TcpStream) -> bool {
    use std::os::fd::AsRawFd;
    let mut pfd = libc::pollfd {
        fd: stream.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: pfd borrows the live socket fd for this non-blocking check.
    let ready = unsafe { libc::poll(&raw mut pfd, 1, 0) };
    if ready <= 0 {
        return false;
    }
    if pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
        return true;
    }
    if pfd.revents & libc::POLLIN != 0 {
        let mut byte = [0u8; 1];
        // SAFETY: MSG_PEEK checks for EOF without consuming bytes.
        let n = unsafe {
            libc::recv(
                stream.as_raw_fd(),
                byte.as_mut_ptr().cast(),
                1,
                libc::MSG_PEEK | libc::MSG_DONTWAIT,
            )
        };
        return n == 0;
    }
    false
}

fn write_sse(stream: &mut TcpStream, ev: &DevEvent) -> io::Result<()> {
    write!(stream, "event: {}\ndata: {}\n\n", ev.event, ev.data)
}

/// Injects the dev client script tag before `</body>`, before `</html>`, or at EOF.
pub(super) fn inject_html(body: &[u8]) -> Vec<u8> {
    let pos = find_ascii_case_insensitive_rfind(body, b"</body>")
        .or_else(|| find_ascii_case_insensitive_rfind(body, b"</html>"))
        .unwrap_or(body.len());
    let mut out = Vec::with_capacity(body.len() + INJECT_TAG.len());
    out.extend_from_slice(&body[..pos]);
    out.extend_from_slice(INJECT_TAG);
    out.extend_from_slice(&body[pos..]);
    out
}

fn find_ascii_case_insensitive_rfind(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .rposition(|window| window.eq_ignore_ascii_case(needle))
}
