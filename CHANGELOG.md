# Changelog

## [0.3.0](https://github.com/fastsnowy/marin/compare/v0.2.1...v0.3.0) (2026-12-23)


### Features

* **guide:** add cell reservation borders, date-time jump UI, and reservation list ([82ab0cb](https://github.com/fastsnowy/marin/commit/82ab0cb786c5b25cd1da2aab93bb93319c0f7964))
* **guide:** add reserved filter preset, slot matching, and JST jump parser ([0dcf43a](https://github.com/fastsnowy/marin/commit/0dcf43af191215e8ee5b53a65bfb3f8d216b3a29))
* **guide:** highlight reservations, add date-time jump, and show reservation list ([b20a080](https://github.com/fastsnowy/marin/commit/b20a080a303d7e67a7503178634eb9482a249c7f))
* **guide:** replace date jump popover with permanent date bar ([b145c1f](https://github.com/fastsnowy/marin/commit/b145c1fb29a6659b58d799ff62a634fb27569b12))
* **plugins:** add folder settings and Marin.revealPath ([5d3c87f](https://github.com/fastsnowy/marin/commit/5d3c87f88892956bccf77f270a82933bd6478225))
* **plugins:** add folder settings and Marin.revealPath ([b22003c](https://github.com/fastsnowy/marin/commit/b22003c8f11ba6b8bd7df434f2be728c74932d78))


### Bug Fixes

* **guide:** address review findings and expose guide view in plugin state ([36682c8](https://github.com/fastsnowy/marin/commit/36682c83e6d1615ab91b32a044c3e050a9b49ba8))
* **plugins:** address review of folder settings and revealPath ([c528158](https://github.com/fastsnowy/marin/commit/c528158771f1c06a64edb654b0037bc591ca3712))
* **source:** paginate EPGStation reserves and record service IDs ([6603c53](https://github.com/fastsnowy/marin/commit/6603c53663dd65baa4d009f4f4056c888a4938b6))

## [0.2.1](https://github.com/fastsnowy/marin/compare/v0.2.0...v0.2.1) (2026-12-19)


### Bug Fixes

* capture popup close, timeline zoom reset, Windows update freeze, and shell/plugin bugs ([#65](https://github.com/fastsnowy/marin/issues/65)) ([b8f7f73](https://github.com/fastsnowy/marin/commit/b8f7f73cf33a71fbb4d27f01755a89293f084af3))

## [0.2.0](https://github.com/fastsnowy/marin/compare/v0.1.1...v0.2.0) (2026-12-17)


### Features

* **capture:** implement Premiere Pro-style timeline, shuttle playback, and zero-delay target capture ([fa6e749](https://github.com/fastsnowy/marin/commit/fa6e7499e5dd20aae5e87128ff7d7260a97a47da))
* **capture:** multi-track capture timeline, target-first opening, and player quick capture ([175a2dc](https://github.com/fastsnowy/marin/commit/175a2dcc6dde60b140d8f67c24ac6b9e32182bc6))
* **player:** add instant quick capture/copy commands, toolbar item, and plugin actions ([a3e2477](https://github.com/fastsnowy/marin/commit/a3e24776dc7ea7215490f0565e850399d2071a7f))
* **player:** merge capture toolbar buttons into split button ([ee59133](https://github.com/fastsnowy/marin/commit/ee59133a4a8ef2924c1be839ade68e6b8eaa8274))
* **player:** merge capture toolbar buttons into split button ([7071489](https://github.com/fastsnowy/marin/commit/7071489db6ca45d3e376812e1f8c965a31ec2d45))


### Bug Fixes

* **capture:** address second-round review findings on expansion, captions, and filmstrip ([0227b0f](https://github.com/fastsnowy/marin/commit/0227b0ffe13d73e44eaf1f8544c0e91ca61febf6))
* **capture:** fix expansion/waiter races, shuttle edge loops, bottom bar stability, and caption scan worker ([87eff32](https://github.com/fastsnowy/marin/commit/87eff3241d83a2ab683940d9c544ba3e9c249ee2))
* **capture:** fix timeline caption scans, buffer cache keys, scene races, and plugin parity ([e5b7fbb](https://github.com/fastsnowy/marin/commit/e5b7fbb93058d1631fdd759cfb2a34a601f6c872))
* **capture:** handle B-frame reorder offsets, caption cancellation, and SMPTE/ruler edge cases ([de7586c](https://github.com/fastsnowy/marin/commit/de7586cf90c91687d6e8c5d556f0ffb8865f5f87))
* **player:** serialize quick capture worker, preserve save results, and update toolbar check coordinates ([9020be7](https://github.com/fastsnowy/marin/commit/9020be7d52635d8c75f3cbb9ce5c74282b7ad52d))
