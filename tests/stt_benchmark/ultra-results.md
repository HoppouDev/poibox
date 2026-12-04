# Parakeet Ultra comparison — 21 November 2026

These measurements predate restoration of the manual input-gain slider and its meter adjustment.
The new manual setting defaults to neutral (0 dB).

The evaluated app used Moondream Parakeet Ultra 0.6B with **no input-gain processing**.
Manual/automatic gain controls, saved settings and the shared settings callback had been removed for these measurements.
The input-level meter remained; obsolete gain keys were ignored without resetting other settings.

CPU uses the upstream dynamic INT8 export.
GPU uses locally prepared block-32 weight-only INT8 matrix weights from the pinned FP32 export.
Kokoro is unchanged.
Ultra downloads use separate directories from v2.

## Word error rate

Both models were freshly tested through the same current capture/downmix, 48→16 kHz resampling, Silero VAD, partial/final decoding and text cleanup.
This isolates the model change from historical engine changes.
VAD resets per clip; there is no forced EOF flush.
The replay adds one second of pre-roll and three seconds of trailing silence to each saved WAV, including its existing context.

Twelve reserved speakers contribute sixteen recordings: twelve longer clips and four short phrases.
Each has original, quiet (-22 dB), added-noise (15 dB SNR) and quiet-with-noise variants, repeated twice.
Each model/backend sees 128 speech trials and 1,208 reference words, plus eight noise-only control trials.
Variants and repetitions are not independent recordings.
Scoring ignores case/punctuation and preserves contractions.

| Compute | Parakeet v2 | Parakeet Ultra |
|---|---:|---:|
| CPU | 18 / 1,208 (1.49%) | 22 / 1,208 (1.82%) |
| GPU | 20 / 1,208 (1.66%) | 16 / 1,208 (1.32%) |

No model/backend skipped an offline utterance or transcribed a noise-only control.
Ultra improves GPU WER and worsens CPU WER on this small English set.
These final results supersede the earlier gain-enabled comparisons: the processing pipeline and replay context changed.
They do not establish accuracy on conversational audio, physical microphones, other languages or a particular Windows laptop.

## Processing times

Mean processing time per speech trial, excluding model initialization:

| Compute | Parakeet v2 | Parakeet Ultra |
|---|---:|---:|
| CPU | 403.90 ms | 412.87 ms |
| GPU | 543.32 ms | 534.62 ms |

Replay is accelerated; these are processing times, not microphone-to-speech latency.
Nested stages overlap.
CPU nice 0 and GPU Normal (16 pending dispatches) match the app's highest built-in settings.
GPU tests use Vulkan on Linux.
The first inference can include warm-up; small differences are not speed guarantees.
Every stage's call count and mean are saved in each linked report.

## Live capture and synthesis

Four recordings were replayed through private PipeWire capture and the complete current STT/TTS pipeline for v2 CPU, Ultra CPU, v2 GPU and Ultra GPU.
All four configurations produced the same outcome: three exact transcripts with synthesized output, and no final transcript for `2609-156975-0000-quiet-noise`.
That missed 11-word clip gives 11/33 errors (33.33% WER) in this separate four-clip check.
Missing speech is counted as an error and has no successful round-trip time.

Continuous live capture differs from the isolated, reset-per-clip offline replay.
The reason for this shared quiet/noisy-clip failure was not isolated.
It remains a limitation of the final pipeline; changing to Ultra did not eliminate it.
Input levels were controlled through system recording settings for this run.
The [live report](../dataset/results/20261121-ultra-live-no-gain/report.md) includes every stage average, captured/generated WAVs and timing endpoints.
Those synthesis timings precede removal of the TTS pitch adjustment; they do not measure the current natural-speed synthesis path.
STT WER is unaffected.

## Artifacts and reproduction

The gitignored [result directory](../dataset/results/20261121-ultra-no-gain/) preserves fixture/model hashes, manifests, generated engine sources, executables, provider profiles, jobs, transcripts and per-stage timings:

- [CPU v2](../dataset/results/20261121-ultra-no-gain/v2-cpu/report.md)
- [CPU Ultra](../dataset/results/20261121-ultra-no-gain/ultra-cpu/report.md)
- [GPU v2](../dataset/results/20261121-ultra-no-gain/v2-gpu/report.md)
- [GPU Ultra](../dataset/results/20261121-ultra-no-gain/ultra-gpu/report.md)
- [Full PipeWire/STT/TTS checks](../dataset/results/20261121-ultra-live-no-gain/report.md)

Use `uv run python -m tests.stt_benchmark.replay RESULT_DIR`, with `--gpu`, `--model PATH` and `--manifest PATH` as needed.
The saved executables accept their job JSON directly; adjust output paths before replaying to retain original data.
The full benchmark exercises private PipeWire capture and synthesized output; all audio stays local, with no physical playback or VRChat transmission.
