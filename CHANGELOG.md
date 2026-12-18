# Changelog

## [0.2.1](https://github.com/fastsnowy/marin/compare/v0.2.0...v0.2.1) (2026-12-18)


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
