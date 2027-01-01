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

## Audio QA

Build with current stable Rust and a C++ compiler. Place the Songwalker Core checkout in `../songwalker-core` relative to this checkout.

```sh
cargo build --release --locked
```

Scan local audio and keep the review files on the machine doing the analysis.

```sh
songwalker_cli qa scan --root /path/to/music --report qa.jsonl --csv qa.csv --jobs 2
```

The scanner reads MP3, FLAC, PCM WAV, AAC, M4A with AAC audio, and Ogg Vorbis. It measures integrated loudness, sample peak and true peak. Findings include evidence of clipping, possible dropouts, and sustained close pitches worth listening to. The JSONL includes timestamps and the number of inconclusive pitch windows. Dense mixes and intentional dissonance need listening and musical judgment.

Rerun the same command to resume. Matching rows reuse prior results when the encoded audio and analyzer version match. The CSV contains the current directory snapshot and review IDs. A file that fails to decode has its own error row.

Select specific IDs from the CSV and write one reviewed ID per line to `approved.txt`. Use a separate journal directory with space for the selected originals.

```sh
songwalker_cli qa apply --root /path/to/music --report qa.jsonl --approve approved.txt --journal qa-journal
songwalker_cli qa restore --root /path/to/music --journal qa-journal --id REVIEW_ID
```

Apply supports verified MP3 ID3v2.3 and v2.4 files, including files without an existing ID3v2 tag. It writes `CT_QA_*` fields, preserves original tag frames and audio bytes, and verifies a staged copy before replacement. Header flags or unsupported layouts can cause a file to be skipped. Other formats keep their QA results in JSONL and CSV. If the source changed since review, scan it again. Keep the journal until the results are verified. Before running Apply on a NAS share, verify replace and restore with disposable copies on that same share.

A source file can also be checked against explicit rules and an optional rendered PCM WAV.

```sh
songwalker_cli qa score mix.sw --rules harmony.json --wav mix.wav
```

Use a JSON array such as `[{"start_beat":0,"end_beat":4,"pitch_classes":[0,4,7]}]`. Beat ranges are zero-based and end-exclusive. C is pitch class zero. The score and WAV must start at the same point. WAV measurements can flag a tuning discrepancy when a stable isolated oscillator has a clear expected pitch. Polyphonic or sample-based pitches can be inconclusive.

Run the six-format regression on generated files with `python3 tests/qa_batch.py target/debug/songwalker_cli`. It requires FFmpeg and FFprobe with the encoders used in the fixture. Run `cargo test --lib qa` from the Core checkout for the signal and timing tests.

## MIDI file interchange

```sh
songwalker_cli import-midi take.mid take.sw
songwalker_cli export-midi take.sw edited.mid
songwalker_cli export-midi project.swa project.mid
```

Import a Type 0 or Type 1 Standard MIDI File with ticks per quarter note.
The editable `.sw` preserves note timing at a 120 BPM reference and keeps
original MIDI conductor and channel events in the source metadata comment.
Export writes a Type 1 file at the original tick division. Keep the
metadata comment and imported track function names to retain conductor
events and channel routing. Use a new output filename for each conversion.

Playback uses basic synths. MIDI program, controller and pitch-bend
messages remain available for export. Use a WAV for authored effects and
tuning, or keep the Songwalker source for later edits.

## Wave-to-score preview

```sh
songwalker_cli analyze-audio recording.flac
songwalker_cli wave-to-project recording.flac draft.sw --bpm 120 --meter 4 --downbeat 0
songwalker_cli wave-to-project recording.wav draft.swa --bpm 120 --downbeat 0 --quantize 4
songwalker_cli draft.swa reference-render.wav
songwalker_cli qa loudness reference-render.wav
```

The preview uses the same Rust analysis and project generation as Studio. It accepts WAV, MP3, and FLAC. Use `--omit-pitched` or `--omit-percussion` to exclude a part. By default, note starts use the observed timing. `--quantize` sets subdivisions per beat. Pass a reviewed tempo when beat evidence is ambiguous.

The analysis and project report go to standard output as JSON. Progress and errors go to standard error as JSON objects. A failed import leaves the destination alone. A `.swa` embeds the original bytes when they fit the archive limit. Use `.sw` and retain the separate recording for larger files.

The loudness command reports integrated LUFS, true peak and a suggested master gain. Apply that gain in Studio or edit the song before rendering again. Existing tuning and export commands remain available. The preview’s release gate is tracked with Studio.
