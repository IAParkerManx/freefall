# Freefall clients for Windows and Linux

Rust workspace: `core` (shared, OS-neutral), `windows`, `linux`. The macOS
client is the Swift package in `app/` (moving to `clients/macos/`). Layout,
technology choice and first tasks: `MONOREPO.md`.

```
make test-clients       # every Rust test, plus end-to-end runs against the real brain with the fake model
make test-windows       # Windows crate only
make test-linux         # Linux crate only
make build-clients      # release binaries
```

Every test runs on any OS: the OS seams (`core/src/backend.rs`: capture,
accessibility, input, process identity) have fakes (`core/src/fakes.rs`) that
never capture the real screen or touch the real pointer or keyboard. The
end-to-end tests start the brain with the scripted fake model
(`scripts/fake_brain.py`, loopback only, no key) when `FREEFALL_PYTHON` points
at a Python with the brain installed; `make test-clients` sets it.

Try a client against a local brain, with the fakes:

```
cargo run --manifest-path clients/Cargo.toml -p freefall-linux -- --fake --text "show me a dry run"
```

## Windows client

The Windows client has real backends (`clients/windows/src/win/`):

| Seam | How |
|---|---|
| Process identity | `OpenProcess` + `GetProcessTimes` (pid plus creation time); `--private NAME` matches an executable name or a window title |
| Capture | GDI: `BitBlt` of the monitor for full screen; Private mode draws each of the target's windows with `PrintWindow(PW_RENDERFULLCONTENT)`, composites them onto black and masks the rest |
| Accessibility | UI Automation, one cache request per target window, password fields never read |
| Background mode | UIA patterns (Invoke, Toggle, SelectionItem, ExpandCollapse, Value, focus) for element lines; window messages posted to the target's own windows for pixel lines. Key combos with modifiers need drive mode |
| Drive mode | `SendInput`, tagged, refused while you hold a modifier; asks you at the terminal first |
| Esc twice, takeover | Low-level keyboard and mouse hooks on their own thread |

One command on Windows (installs the brain in `.venv`, builds the client, starts the brain on loopback, runs one request):

```powershell
.\scripts\windows\freefall.ps1 -Demo                                  # scripted model, no key, dry run
.\scripts\windows\freefall.ps1 -Text "open the File menu" -Provider openrouter:anthropic/claude-haiku-5.5
.\scripts\windows\freefall.ps1 -Text "press Save" -Mode background -Private notepad
```

Or by hand: `freefall serve` in one terminal, then
`freefall-windows.exe --text "..." [--mode dry-run|background|drive] [--private NAME] [--display N]`
(`--list` prints the displays).

Status: it builds and passes clippy for `x86_64-pc-windows-msvc`, and every
pure part is tested on any OS, but it has not yet been run against a real
Windows desktop. Known limits: voice is not wired into this client yet (text
requests only); background pixel input through window messages works with
classic Win32 apps and is hit-and-miss with apps that read raw input
(some games, some Chromium widgets), where element lines or drive mode work
better; an elevated (administrator) target refuses input from a normal
process.

Dependencies are pinned exactly in `Cargo.toml` and fixed with checksums in
`Cargo.lock`; build with `--locked`. Add one only pinned, with a reason.
