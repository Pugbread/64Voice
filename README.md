# 64Voice

On-device dictation for macOS. Hold **Right Option**, talk, let go, and the text is pasted where
you're typing. The recording notch spawns at your mouse cursor and flies into the emptiest nearby
spot on screen, so it never covers what you're reading.

A small rewrite of the ideas in [FluidVoice](https://github.com/altic-dev/FluidVoice) (GPLv3):
same Parakeet speech models via [FluidAudio](https://github.com/FluidInference/FluidAudio), none of
the rest.

There is also a [version for Windows 10 and 11](windows/README.md), on Intel, AMD and ARM. It is
finished but hasn't been tested on a real Windows computer yet.

## Build and run

```bash
scripts/build-app.sh release --install
```

That builds `build/64Voice.app`, copies it to `/Applications` and launches it. It lives in the
menu bar. The first launch opens Settings so you can grant **Microphone** and **Accessibility**
(needed for the hotkey and pasting). **Screen Recording** is optional and powers smart placement.

macOS ties those permissions to the app's code signature. Set `SFV_SIGN_IDENTITY` to a code
signing identity from your keychain (`security find-identity -v -p codesigning`) so they survive
rebuilds; without one the script ad-hoc signs and macOS asks again after every build.

## Using it

| Do this | What happens |
| --- | --- |
| Hold Right Option, talk, release | Push-to-talk: transcribes and pastes on release |
| Tap Right Option | Hands-free: records until you tap again |
| Esc while recording | Cancel, nothing is pasted |
| Right Option + another key (⌥2 = @) | Treated as typing; the mic never opens |

Change the key (Right ⌘, Right ⌃, Fn) and mode in Settings → General.

## Microphone

Pick a mic once in the menu bar or Settings → Microphone. The choice is stored by the device's
stable UID and never reset: if it's unplugged, that one recording uses the system default and the
next one goes back to your mic as soon as it's connected. 64Voice routes its own capture to the
mic directly and never changes the system default input. On first launch it adopts the mic you
had selected in FluidVoice.

## 64Voice Mic: mute calls while dictating

64Voice can add a virtual microphone, **64Voice Mic**, that carries your 64Voice mic and goes
silent while you dictate. Choose it as the input device in Discord (or any call app) and you're
muted in the call whenever you talk to 64Voice: from the moment you press the hotkey until the
recording ends.

```bash
scripts/install-mic-driver.sh               # one time; asks for your admin password
scripts/install-mic-driver.sh --uninstall   # remove it again
```

Installing restarts Core Audio, which cuts all sound for a second or two. Then pick
**64Voice Mic** in Discord → Settings → Voice & Video → Input Device. Leave the system input on
your real mic. Turn it off in Settings → Microphone.

64Voice only opens your mic while an app is actually listening to 64Voice Mic. If 64Voice isn't
running, 64Voice Mic is silent. The driver is [BlackHole](https://github.com/ExistentialAudio/BlackHole)
0.7.1 (GPLv3) built under its own name; see `Driver/`.

## Speech models

- **Parakeet v2** (default): English, best accuracy. Reuses FluidVoice's download if present.
- **Parakeet v3**: 25 European languages. Downloads ~450 MB on first use.

Models live in `~/Library/Application Support/FluidAudio/Models`. The first load after install
compiles for the Neural Engine (~20 s, once); after that it loads in well under a second.

## Dictionary

Add names and terms that dictation gets wrong in Settings → Dictionary, or with **Add Word to
Dictionary…** in the menu bar. 64Voice then spells them your way ("roblox" → "Roblox") and picks
them up when they're misheard. If one keeps coming out the same wrong way, open the word and put
that under **Sounds like** ("row blocks").

The words live in `~/Library/Application Support/64Voice/dictionary.json`. You can edit the file
by hand; changes apply to the next dictation. Only `text` is required:

```json
{ "version": 1, "entries": [ { "text": "Roblox", "aliases": ["row blocks"], "enabled": true } ] }
```

With words in the dictionary, 64Voice downloads and loads a second, small speech model (98 MB)
that checks them against the audio. Until it's ready, words are only matched by spelling.

## Smart placement

When you start dictating, 64Voice grabs a low-res capture of the area around the cursor (never
stored), runs edge detection and Vision text detection, and scores hundreds of candidate spots
with a summed-area table: empty space wins, text and the caret line lose, closer is better, and
it won't hop around unless a new spot is clearly better. Without Screen Recording permission it
falls back to below-right of the cursor, flipped near screen edges.

## Dev

```bash
swift build
.build/debug/SixtyFourVoice --transcribe a.wav b.wav --dictionary words.json   # name, ms, transcript
.build/debug/SixtyFourVoice --benchmark speech.wav --dictionary words.json     # release-to-text times
.build/debug/SixtyFourVoice --render-dictionary page.png --dictionary words.json
.build/debug/SixtyFourVoice --demo-overlay            # play every notch state at the cursor
SFV_PLACEMENT_DEBUG=/tmp/placement .build/debug/SixtyFourVoice   # dump placement heatmaps
```

`SFV_DICTIONARY=words.json` runs the app itself with another dictionary. Without `--dictionary` these run with an empty dictionary; they never touch yours. Run the tests
with `Tests/run.sh`, or with `swift test` if Xcode is selected (`xcode-select -p`).

See [ARCHITECTURE.md](ARCHITECTURE.md) for the module layout.

License: GPLv3 (derived from FluidVoice).
