//! PTY-backed terminal session: shell process + libghostty-vt screen state.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use winit::event_loop::EventLoopProxy;

use crate::terminal::Terminal;
use crate::Msg;

pub struct Session {
    pub terminal: Terminal,
    pub title: String,
    writer: Box<dyn Write + Send>,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
}

impl Session {
    pub fn open(
        id: u64,
        rows: u16,
        cols: u16,
        cell_w: u32,
        cell_h: u32,
        proxy: EventLoopProxy<Msg>,
    ) -> std::io::Result<Self> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: cell_w.saturating_mul(cols as u32) as u16,
                pixel_height: cell_h.saturating_mul(rows as u32) as u16,
            })
            .map_err(|e| std::io::Error::other(e.to_string()))?;

        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        let title = Path::new(&shell)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "shell".into());

        let mut cmd = CommandBuilder::new(&shell);
        cmd.arg("-l");
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "lumen");
        cmd.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
        // GUI apps launched by LaunchServices often have no locale variables,
        // unlike apps launched from a shell. Give zsh a UTF-8 character locale
        // in that case so ZLE computes prompt and wrapped-suggestion widths
        // correctly. Preserve any locale explicitly supplied by the user.
        if std::env::var_os("LANG").is_none()
            && std::env::var_os("LC_ALL").is_none()
            && std::env::var_os("LC_CTYPE").is_none()
        {
            cmd.env("LC_CTYPE", "UTF-8");
        }
        if let Ok(home) = std::env::var("HOME") {
            cmd.cwd(home);
        }

        // zsh gets OSC 133 prompt markers via a ZDOTDIR shim. The shim restores
        // the user's ZDOTDIR before sourcing their dotfiles, so nothing in the
        // user's configuration is modified.
        if Path::new(&shell)
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.starts_with("zsh"))
            .unwrap_or(false)
        {
            if let Some(dir) = zsh_integration_dir() {
                if let Some(old) = std::env::var_os("ZDOTDIR") {
                    cmd.env("LUMEN_ORIG_ZDOTDIR", old);
                }
                cmd.env("LUMEN_INTEGRATION_DIR", &dir);
                cmd.env("ZDOTDIR", &dir);
            }
        }

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| std::io::Error::other(e.to_string()))?;

        std::thread::Builder::new()
            .name(format!("pty-{id}"))
            .spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if proxy.send_event(Msg::Data(id, buf[..n].to_vec())).is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                let _ = proxy.send_event(Msg::Exited(id));
            })
            .ok();

        let terminal = Terminal::new(cols, rows, cell_w.max(1), cell_h.max(1), title.clone())
            .ok_or_else(|| std::io::Error::other("libghostty-vt init failed"))?;

        Ok(Self {
            terminal,
            title,
            writer,
            master: pair.master,
            child,
        })
    }

    pub fn process(&mut self, bytes: &[u8]) {
        self.terminal.feed(bytes);
        let title = self.terminal.title();
        if !title.is_empty() {
            self.title = title;
        }
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.process_id()
    }

    pub fn write(&mut self, bytes: &[u8]) {
        if self.writer.write_all(bytes).is_ok() {
            let _ = self.writer.flush();
        }
    }

    pub fn resize(&mut self, rows: u16, cols: u16, cell_w: u32, cell_h: u32) {
        let rows = rows.max(2);
        let cols = cols.max(2);
        self.terminal.resize(cols, rows, cell_w, cell_h);
        let _ = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: cell_w.saturating_mul(cols as u32) as u16,
            pixel_height: cell_h.saturating_mul(rows as u32) as u16,
        });
    }

    pub fn scroll_lines(&mut self, lines: i32) {
        self.terminal.scroll_lines(lines);
    }

    pub fn scroll_bottom(&mut self) {
        self.terminal.scroll_bottom();
    }

    pub fn scroll_to(&mut self, row: u64) {
        self.terminal.scroll_to(row);
    }

    pub fn app_cursor(&self) -> bool {
        self.terminal.app_cursor()
    }

    pub fn bracketed_paste(&self) -> bool {
        self.terminal.bracketed_paste()
    }
}

fn zsh_integration_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("LUMEN_SHELL_DIR") {
        let dir = PathBuf::from(dir).join("zsh");
        if dir.join(".zshenv").is_file() {
            return Some(dir);
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(macos) = exe.parent() {
            if let Some(contents) = macos.parent() {
                let dir = contents.join("Resources/shell/zsh");
                if dir.join(".zshenv").is_file() {
                    return Some(dir);
                }
            }
        }
    }

    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("shell/zsh");
    dir.join(".zshenv").is_file().then_some(dir)
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}
