# asak

`asak` is a keyboard-driven audio tool for the terminal. Open a file to follow its waveform during playback, or record a WAV take from your microphone.

<img width="912" height="740" alt="SCR-20261203-haww" src="https://github.com/user-attachments/assets/21f8da4a-d9b5-4af4-be2f-5626f7503956" />


## Install

### From GitHub Releases

On macOS or x86_64 Linux, run the installer for the latest release:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/chaosprint/asak/releases/latest/download/asak-installer.sh | sh
```

On x64 Windows, download `asak-x86_64-pc-windows-msvc.zip` from the [latest release](https://github.com/chaosprint/asak/releases/latest). Extract it and place `asak.exe` in a folder on your `PATH`.

### With Cargo

To build with Cargo on Debian or Ubuntu, install the audio development packages first. The default build includes JACK support.

```sh
sudo apt install libasound2-dev libjack-jackd2-dev
```

With a Rust toolchain installed, get the published release from crates.io:

```sh
cargo install --locked asak
```

To use the version in this checkout, run this from the repository root:

```sh
cargo install --locked --path .
```

## Play a file

To play a file you already know, pass it to `asak`:

```sh
asak take.wav
```

Playback starts at once. Press `Esc` to stop and go to the file's folder, with the file highlighted. Press `q` to quit.

To browse instead, open a terminal in the folder containing the audio file you want to play. Run `asak` and press `Enter` on **play**. The search box has focus. Type part of the filename to filter the current folder. The browser recognizes WAV, MP3, Ogg, FLAC, M4A (AAC or ALAC), AIFF and CAF files.

Press `↓` to move into the results. Use the arrow keys to highlight your file, then press `Enter` to play it.

During playback, the playhead moves across the waveform for the whole file. The level meter below it shows the file's own channels, the same way as when recording (see below). A file with more channels than your output device is mixed down so every channel is heard: left channels to the left, right channels to the right, and the rest, the LFE included, to both. Press `Space` to pause or resume. Playback stops at the end of the file. Press `Space` there to play it again, or press `l` to turn looping on or off.

To move around in the file:

- Hold `←` or `→` to scrub backwards or forwards. A tap moves a fifth of a second, and holding the key goes faster the longer you hold it, like spooling tape.
- `↑` jumps 1 second back and `↓` jumps 1 second forward. Hold `Shift` to jump 3 seconds, or `Option` (`Alt`) to jump 10 seconds.

Press `Esc` to stop playback and return to the file list.

From the list, press `/` to edit the search. Press `Backspace` in the list to go up a folder with the previous filter restored. Press `Esc` in the list to return home. At home, press `q` to quit.

## Record a take

Choose **record** from the home menu. The filename defaults to a timestamp ending in `.wav`. Edit it if needed.

Below the name are the options for the take. Press the down arrow to move through them and the left or right arrow to change one:

- **input**: the device to record from.
- **sample rate**: only the rates the device supports are listed.
- **bit depth**: 16-bit, 24-bit or 32-bit float.

Below **input**, **level** shows what the selected input hears right now, so you can tell at a glance which one picks up sound before you record.

The **size** line shows about how much disk space one minute takes with these settings. Press `Enter` from any row to start.

The monitor shows the last five seconds of recorded audio. Below it, the level meter shows the peak of every input channel: mono fills from left to right, stereo grows outwards from the middle, and three to eight channels get a numbered row each. Past eight, two channels share a row, one in the upper half and one in the lower. When a channel reaches full scale its bar turns red and its **clip** light stays on for two seconds. Press `Space` to pause, then press it again to resume. Paused time is left out of the take.

Press `Enter` to save. By default, the 32-bit floating-point WAV goes into the directory where you launched `asak`. After saving, the app returns home. Open **play** to find the take in its folder.

To discard a take, press `Esc`. Recording pauses while you decide. The default choice is **keep**. Press `Esc` again to return to the take in its previous state. To delete it, select **discard** and press `Enter`.

## Choose an audio device

Open **settings**. Highlight **playback** to change the output device or **recording** to change the input. Press `Enter` to open the device list. Move the highlight to the device you want, then press `Enter` to finish. While the recording list is open, **level** under it shows the highlighted input live. Press `r` if you need to rescan after plugging in a device.

The **about** screen shows the running version.

## Development

From the repository root, use `cargo run --locked` to launch the app. To run the same checks as CI:

```sh
cargo fmt --all -- --check
cargo clippy --all --all-features
cargo test --locked
```

Build the release binary with `cargo build --release --locked`. The build script writes shell completions to `target/completions` and the man page to `target/man`.
