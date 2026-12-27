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
