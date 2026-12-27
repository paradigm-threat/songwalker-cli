# Songwalker CLI

Build with the sibling `songwalker-core` checkout.

```sh
cargo build --release --locked
cargo test --locked
```

Compile or validate a source score with `pack`. Use `describe` to inspect the audio clock or `stream-pcm` to generate an exact sample range. The stream is 44.1 kHz, signed 16-bit little-endian stereo PCM.

```sh
songwalker_cli pack still-water.sw still-water.score.json
songwalker_cli describe still-water.score.json
songwalker_cli stream-pcm still-water.score.json 44100 4096
```

## Open a live score in Clevertree Music

```sh
songwalker_cli serve still-water.sw
songwalker_cli serve still-water.sw 192.168.1.20:48719 floor common
```

Open the printed `playlist.m3u` URL in Music. Use localhost for a player on the same computer or the host's private LAN IPv4 address for other devices. Optional track names supply chord-root and held-note cues for the Music screensaver. The CLI serves a finite, seekable WAV stream generated from the score. Published playback in browsers that enforce HTTPS needs an HTTPS source or the Songwalker editor's own streaming player.

## Songwalker archives

Use `songwalker_cli pack-archive archive-project.json song.swa`. Paths in the project file are relative to its directory. The entry and included source files stay in the archive. Specify the preset indexes, descriptors, and samples as assets. Use the reference from the song or the preset library for each asset. If an eligible archive would reach 5 MB, the packer moves the largest compressed assets with a supplied HTTPS link out of the archive.

```json
{
  "entry": "song.sw",
  "source_files": ["parts/intro.sw"],
  "assets": [
    {
      "path": "samples/pad.wav",
      "reference": "./samples/pad.wav",
      "link": "https://music.example.org/samples/pad-v1.wav"
    }
  ]
}
```

`--check`, `describe`, `stream-pcm`, and `serve` accept `.swa`. The native PCM routes support oscillator songs and pinned, embedded WAV presets. The browser and JS SDK also resolve linked assets. For native Music use `serve` to expose an archive as a seekable audio URL on a private network.

## Convert legacy rests

`songwalker_cli migrate-rests old.sw new.sw` writes a new copy with standalone
durations. For an archive, use `songwalker_cli migrate-rests old.swa new.swa`.
The converter updates included Songwalker source files and keeps samples and
links. Choose an output path that does not already exist.
