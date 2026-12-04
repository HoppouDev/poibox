# Speech benchmark recordings

Source: [LibriSpeech, OpenSLR SLR12](https://www.openslr.org/12/), by Vassil Panayotov, Daniel Povey, Guoguo Chen and Sanjeev Khudanpur.
License: [Creative Commons Attribution 4.0](https://creativecommons.org/licenses/by/4.0/).
The original audio is read English from LibriVox audiobooks.

`test-clean` and `test-other` are downloaded in full; archives are checked against [OpenSLR's published MD5 checksums](https://www.openslr.org/resources/12/md5sum.txt).
These checksums detect download corruption.
Selected recordings are converted without trimming to mono 48 kHz PCM16 for playback through the real recording pipeline.
`manifest.json` records transcripts, source IDs, durations and SHA-256 hashes of the actual benchmark WAVs.

Quiet variants attenuate the recording by 0.08 (about -22 dB).
Noise variants add seeded uniform noise at 15 dB RMS SNR.
These are synthetic degradations; the unaltered `test-other` recordings supply naturally more challenging speech.
Bulk archives, extracted originals, WAVs and generated results are gitignored.
