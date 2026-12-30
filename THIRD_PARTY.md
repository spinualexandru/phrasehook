# Third-party notices

- **[onnxrt-blood](https://github.com/spinualexandru/onnxrt-blood)**, Alex Spinu
  and contributors. Setup fetches the commit pinned in `vendor/onnxrt.rev` and
  prepares its library and test fixtures under `target/onnxrt`.
- **Blood** standard library and packages (`ui`, `ui.app`, `audio`, `http`, `tls`,
  `toml`, `proto`, `regex`, and their transitive dependencies) are pinned by
  `package.lock`. See their distributed package licenses.
- **wgpu-native v29.0.1.1**, the gfx-rs developers, provides the Linux UI renderer.
  The Linux packages include its shared library under the MIT license in
  `third-party/WGPU-NATIVE-LICENSE.txt`. https://github.com/gfx-rs/wgpu-native
- **sherpa-onnx**, copyright 2022–2026 its contributors; context graph copyright
  2023 Xiaomi Corporation; decoder copyright 2023 Pingfeng Luo and Xiaomi
  Corporation. Apache License 2.0. `src/context.blood` and the keyword
  beam-search portions of `src/inference.blood` adapt its context-graph and
  online-transducer keyword-decoder algorithms into Blood.
  Upstream: https://github.com/k2-fsa/sherpa-onnx
  The applicable Apache-2.0 license is included in `LICENSE-APACHE`.
- **SentencePiece**, Google LLC, Apache License 2.0. The unigram tokenizer follows
  its model format and decoding behavior; no SentencePiece binary is linked.
  https://github.com/google/sentencepiece
- **Unicode Character Database 17.0.0**, Unicode, Inc., Unicode License V3.
  `src/unicode_data.blood` is generated from its normalization and casing data. The license
  is included in `third-party/UNICODE-LICENSE.txt`.
  https://www.unicode.org/Public/17.0.0/ucd/
- **Zipformer models** are downloaded separately from sherpa-onnx's model
  releases. Their upstream model licenses and notices apply.
- **Silero VAD**, Silero Team, MIT License, is downloaded separately.
  https://github.com/snakers4/silero-vad

Linux distributions' shared libraries bundled by release packaging retain their
individual licenses; packaging collects installed distribution copyright files
beside them. System utilities and Windows system components are not bundled.
