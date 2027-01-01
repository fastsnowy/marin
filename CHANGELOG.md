# Changelog

## [0.4.1](https://github.com/fastsnowy/marin/compare/v0.4.0...v0.4.1) (2027-01-01)


### Bug Fixes

* **shell:** let the mouse through plugin overlays on Windows ([2e83be7](https://github.com/fastsnowy/marin/commit/2e83be778a8828f2cd5e2524774c12887681776a))
* **shell:** let the mouse through plugin overlays on Windows ([f8e62de](https://github.com/fastsnowy/marin/commit/f8e62dec42bc7377e6495d74b7a98083ab928407))

## [0.4.0](https://github.com/fastsnowy/marin/compare/v0.3.0...v0.4.0) (2026-12-27)


### Features

* **plugins:** let plugins float marin's windows and their own ([e889da2](https://github.com/fastsnowy/marin/commit/e889da2ba6d3bbc75fcaed3dc4376442bba17a02))
* **shell:** edit plugin command shortcuts on the hotkey page ([edfa1d0](https://github.com/fastsnowy/marin/commit/edfa1d075ead83f1357443e42579335e9ef12e87))
* **shell:** fix input editing and add window pinning and placement ([22ca141](https://github.com/fastsnowy/marin/commit/22ca1413da2f74f26d72748d0c8d1f6582e09b48))
* **shell:** pick Mirakurun or EDCB before typing the server's URL ([fb33b73](https://github.com/fastsnowy/marin/commit/fb33b73cf2b0a6463dac0b4061d46c09dea54d13))
* **shell:** pin windows on top and open them clear of the player ([2dd7936](https://github.com/fastsnowy/marin/commit/2dd793679e54f42d454d57657128d91b792d482f))
* **source:** watch live TV from EDCB ([f97fd2a](https://github.com/fastsnowy/marin/commit/f97fd2a3562865a4ee351a3c21b2273f239af3d5))
* **ts:** index every video PID in the PMT ([b34f239](https://github.com/fastsnowy/marin/commit/b34f2391ec6e7e14639d7367065492b629cbe81f))
* watch live TV from EDCB ([468d000](https://github.com/fastsnowy/marin/commit/468d000326817839afd800e07351c7477db0e586))


### Bug Fixes

* **buffer:** index a chunk before readers can see it ([e4661a7](https://github.com/fastsnowy/marin/commit/e4661a77295ce5c90fa14ba721726f39e813fbe3))
* **caption:** lay out vertical writing formats vertically ([893cdf8](https://github.com/fastsnowy/marin/commit/893cdf84e2e6f4ff0e02e67b87f07258ba8d7fc8))
* **capture:** capture the video track that is being watched ([04bcb13](https://github.com/fastsnowy/marin/commit/04bcb1355f9d41038902b0139885ed3a01a8094e))
* **capture:** outline boxless captions and confirm TS sync ([2a8e7cf](https://github.com/fastsnowy/marin/commit/2a8e7cfa4eea0b8340ee8844f981688063f887e5))
* **capture:** preview keyframes, sessions and captions of any video track ([12d1ad4](https://github.com/fastsnowy/marin/commit/12d1ad4951533fc3108241180faf6098b5677490))
* **guide:** search descriptions and extended items in any kana width ([b894f85](https://github.com/fastsnowy/marin/commit/b894f857dfd7289be539ce51a208387594c566e8))
* harden streaming, sub-video capture, captions, and shell window/hotkey handling ([7a6166b](https://github.com/fastsnowy/marin/commit/7a6166bd4f55c188d035d69c1d13d523c5bba2d6))
* **media:** freeze the clock on pause and never step back on resume ([14f3c98](https://github.com/fastsnowy/marin/commit/14f3c98911e5afc977f4b26cdf0188eeffb49523))
* **media:** play streams with only video or only audio ([8e823a7](https://github.com/fastsnowy/marin/commit/8e823a786293d3ab53da08829f1e896267ae31b1))
* **player:** fetch recordings from their own recorder, 32 MiB ahead ([7dc22a4](https://github.com/fastsnowy/marin/commit/7dc22a4c18a61ba7da3a53512a3a4e282cef2b36))
* **player:** list captures in nested folders ([73a2392](https://github.com/fastsnowy/marin/commit/73a2392218b42aff4f675d7822d65130ec4517d0))
* **player:** reject keystrokes that end in a stray dash ([3a1f009](https://github.com/fastsnowy/marin/commit/3a1f009d4f454d2fae078d3cbffce2f6aa41c05a))
* **player:** stay paused when seeking in live timeshift ([c9c5588](https://github.com/fastsnowy/marin/commit/c9c5588c6e718ae0c2998dcc7d7ba55770246697))
* **player:** survive dropped live streams and show recording errors ([930a6f4](https://github.com/fastsnowy/marin/commit/930a6f4fe3502e557e54e60e1a6bf273a5ea9c04))
* **shell:** accept unchanged folder settings from Marin.setSettings ([9329831](https://github.com/fastsnowy/marin/commit/9329831c217857c0427ed5a51811d4390fe8a893))
* **shell:** capture the video track picked in the player ([0128b8a](https://github.com/fastsnowy/marin/commit/0128b8a2b0b6b8d9e5b975817ab342c9df112395))
* **shell:** check for app updates when the player starts from setup ([1b11e60](https://github.com/fastsnowy/marin/commit/1b11e603b283b548ff29bd23ce8f0c81917fcfbc))
* **shell:** keep plugin overlays under open panels and in the player's z-order band on Windows ([21e10f1](https://github.com/fastsnowy/marin/commit/21e10f14865e872cb5f30359a349f51470ae7d85))
* **shell:** leave the plugin update check at start to the main process ([22d6685](https://github.com/fastsnowy/marin/commit/22d668572acc804883762bb9dd0399c61d4ae326))
* **shell:** make the editing keys work in text inputs on macOS ([e1c70a4](https://github.com/fastsnowy/marin/commit/e1c70a4f88d76e7d4dbf0bcf7c559baef39b8315))
* **shell:** read a capture for the clipboard off the UI thread ([9bc4063](https://github.com/fastsnowy/marin/commit/9bc4063a9ef013f0e8760f3057564b899da51211))
* **shell:** release capture preview contexts on Windows ([f864ba1](https://github.com/fastsnowy/marin/commit/f864ba18d75a79727e282d8a90cf216f16bdaead))
* **shell:** share GitHub HTTP clients and report a used-up API quota ([83aa8d3](https://github.com/fastsnowy/marin/commit/83aa8d311cc37178427372bef50c43818dea536c))
* **shell:** stop floating the guide and library once no pinned window hides them ([5fdb764](https://github.com/fastsnowy/marin/commit/5fdb764ec88cc72bfcf8e3fb14c4da07da03123a))
* **source:** bound the wait for stream headers and the event line buffer ([22cf7b3](https://github.com/fastsnowy/marin/commit/22cf7b341cb0f76383d128b9117ab36d6521fb62))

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
