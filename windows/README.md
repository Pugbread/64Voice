# 64Voice for Windows

On-device dictation. Hold **Right Alt**, talk, let go, and the text is pasted where you're typing.
A small notch appears at the mouse cursor and moves into the emptiest spot nearby.

It runs on Windows 10 (1809 or later) and Windows 11, on Intel, AMD and ARM processors. It needs
no graphics card, no administrator rights and nothing else to be installed. 8 GB of memory is enough.

## Install

1. Unzip `64Voice-…-windows-x64.zip` (Intel and AMD) or `…-arm64.zip` (Snapdragon) into a folder
   where it can stay, for example `%LOCALAPPDATA%\Programs\64Voice`. Keep `onnxruntime.dll` next to
   `64Voice.exe`.
2. Start `64Voice.exe`. Windows may say **"Windows protected your PC"**, because these builds aren't
   signed. If you trust where the zip came from, choose **More info**, then **Run anyway**.
3. The settings open and the speech model is downloaded once (661 MB). After that 64Voice works
   offline.

64Voice then waits in the notification area. Turn on **Start with Windows** in Settings → General if
you like. If you move the folder, start it once by hand so that Windows finds it again.

To remove it: turn off **Start with Windows**, quit, and delete the folder,
`%LOCALAPPDATA%\64Voice` (speech model) and `%APPDATA%\64Voice` (settings and dictionary).

## Using it

| Do this | What happens |
| --- | --- |
| Hold Right Alt, talk, release | The text is pasted on release |
| Tap Right Alt | Hands-free: records until you tap again |
| Esc while recording | Cancel, nothing is pasted |
| Right Alt + another key (AltGr+2 = @) | Treated as typing; the microphone never opens |

The key (Right Ctrl, F9 and others) and the mode are in Settings → General. On Korean keyboards
64Voice starts with F9, because Right Alt and Right Ctrl have other jobs there.

**Microphone.** Pick one in the notification area menu or in Settings. The choice is kept: while that
microphone is unplugged, the Windows default is used, and the next recording after it is back uses
it again.

**Clipboard.** Text is pasted through the clipboard, and what was on it comes back right afterwards.
Dictated text is marked so that the clipboard history (Win+V) and cloud sync leave it out.

**Dictionary.** Add names and terms in Settings → Dictionary. 64Voice listens for them and spells them
your way. If one keeps coming out the same wrong way, put that under **Often heard as**. The words
live in `%APPDATA%\64Voice\dictionary.json`, in the same format as on the Mac. You can edit the file;
changes apply to the next dictation. Only `text` is required:

```json
{ "version": 1, "entries": [ { "text": "Roblox", "aliases": ["row blocks"], "enabled": true } ] }
```

**Smart placement.** While you dictate, 64Voice looks at the screen around the cursor to find an empty
spot for the notch. The picture stays in memory for a moment and is never saved.

## Known limits

- **Windows that run as administrator.** Windows doesn't let normal programs type into them. If one is
  in front when the text is ready, 64Voice leaves the text on the clipboard and says so. While such a
  window is in front, Windows also hides the keyboard from 64Voice, so the dictation key doesn't work.
- **No virtual microphone.** The Mac version can mute you in calls while you dictate. On Windows that
  takes a kernel driver signed by Microsoft, so it is left out.
- **Unsigned.** SmartScreen warns at the first start, and some companies block unsigned programs.
- **Secure desktops.** The dictation key doesn't work on the lock screen or in administrator prompts.
- **Remote Desktop.** Run 64Voice on the computer you are dictating to. The remote session has to pass the
  microphone on (Local Resources → Remote audio → Record from this computer).
- Some games read the keyboard in a way that no other program sees.

If something goes wrong, `64Voice.exe --self-test pictures` checks everything 64Voice needs from Windows
and writes pictures of its windows into the folder `pictures`. Crashes are noted in
`%LOCALAPPDATA%\64Voice\errors.log`. Neither contains anything you said.

## Build

Rust 1.92 or later is needed.

On Windows, with the Visual C++ build tools, in Git Bash:

```bash
scripts/package.sh x64      # or arm64; the zip ends up in dist/
```

On a Mac or Linux, with [llvm-mingw](https://github.com/mstorsjo/llvm-mingw) on the `PATH`:

```bash
rustup target add x86_64-pc-windows-gnullvm aarch64-pc-windows-gnullvm
scripts/package.sh x64
```

The script downloads ONNX Runtime 1.30.0, checks its SHA-256, builds, checks that the result only needs
libraries that are part of Windows, and collects the licences.

```bash
cargo test                                             # on any system
cargo run --release --bin voice-dev -- --transcribe a.wav --dictionary words.json \
    --models path/to/model --runtime path/to/onnxruntime   # on any system
cargo run --bin voice-dev -- --render pictures         # pictures of the notch and all settings pages
64Voice.exe --transcribe a.wav                         # on Windows
```

`64Voice.exe` has no console window of its own. To see its output in PowerShell or cmd, wait for it:
`cmd /c start /wait "" 64Voice.exe --transcribe a.wav`.

## How it is made

- `core/` has no Windows in it and is tested on any system: speech recognition, dictionary, settings,
  model download, the course of a dictation (`session.rs`), the notch's motion, placement and painting,
  and the settings pages.
- `app/` is the Windows part. Each thread has one job: `hook.rs` (keyboard), `capture.rs` (WASAPI),
  `insert.rs` (clipboard and pasting), `overlay.rs` (notch), `app.rs` (main thread, settings, tray).

Speech recognition is NVIDIA's Parakeet TDT 0.6B with 8-bit weights on ONNX Runtime, on the processor.
Features, decoding and the dictionary are 64Voice's own code. Each recording is decoded twice from one run
of the large network: once plainly, and once leaning towards the words in the dictionary. Only where the
second result contains one of those words does it replace the words heard at that moment, so everything
else stays as it was.

Everything on screen is painted by the processor, so it looks the same over Remote Desktop, in virtual
machines and without a working graphics driver. The settings window uses real Windows controls for the
keyboard and screen readers.

The program is licensed under GPL 3.0 like the rest of 64Voice. The speech models are by NVIDIA under
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/), converted to ONNX by the
[sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) project. The licences of everything else are in the
`licenses` folder of the zip.
