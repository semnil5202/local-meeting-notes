# 개발 및 macOS 빌드

Apple Silicon Mac, Node.js 22, Rust stable, Xcode Command Line Tools가 필요합니다. 저장소 루트에서 npm 의존성을 설치합니다.

```sh
npm ci
```

## 실행 엔진 준비

아래 macOS arm64 실행 파일을 한 폴더에 준비합니다.

- `ffmpeg`
- `whisper-cli`
- `whisper-vad-speech-segments`
- `sherpa-onnx-offline-speaker-diarization`

같은 폴더에 [Silero VAD v6.2.0의 GGML 모델](https://huggingface.co/ggml-org/whisper-vad/blob/9ffd54a1e1ee413ddf265af9913beaf518d1639b/ggml-silero-v6.2.0.bin)인 `ggml-silero-v6.2.0.bin`도 준비합니다. [전사·참여자 분리 설정과 검증 이력](transcription-and-diarization.md)에 적용 범위와 비교 결과를 기록합니다.

macOS 15.0 대상 번들에는 시스템 라이브러리만 사용하는 arm64 엔진이 필요합니다. Whisper에는 `CMAKE_OSX_DEPLOYMENT_TARGET=15.0`, `GGML_NATIVE=OFF`, `BUILD_SHARED_LIBS=OFF`, `GGML_METAL=ON`, `GGML_METAL_EMBED_LIBRARY=ON`을 지정합니다. FFmpeg의 컴파일·링크에는 `-mmacosx-version-min=15.0`을 적용하고 M4A·MP3·WAV 입력과 PCM WAV 출력을 활성화합니다. Sherpa는 공식 릴리스의 macOS arm64 정적 빌드를 사용할 수 있습니다. [Sherpa ONNX 공식 릴리스](https://github.com/k2-fsa/sherpa-onnx/releases)

`whisper-cli`와 `whisper-vad-speech-segments`는 동일한 Whisper 소스와 빌드 설정으로 준비합니다. CMake에서 예제 빌드를 켠 뒤 두 타깃을 빌드합니다.

FFmpeg의 확정 전사 전처리에는 `volume`과 `alimiter` 필터가 필요합니다. 최소 필터 구성으로 빌드하는 경우 `--enable-filter=aresample,aformat,anull,volume,alimiter`를 지정합니다.

준비한 엔진 폴더의 절대 경로를 지정합니다. 이 명령은 엔진의 아키텍처, 최소 macOS 버전, 동적 라이브러리 의존성, FFmpeg 필터와 VAD 모델의 SHA-256을 확인해 `src-tauri/runtime/`에 복사합니다.

```sh
npm run prepare:runtime -- "/absolute/path/to/engines"
```

## 모델 팩 준비

- **전사.** `.local/model-pack/`에 `ggml-large-v3-turbo-q5_0.bin`을 저장합니다. [Whisper Large V3 Turbo Q5_0](https://huggingface.co/ggerganov/whisper.cpp/blob/main/ggml-large-v3-turbo-q5_0.bin)
- **참여자 분리.** `.local/speaker-model-pack/`에 두 ONNX 파일을 저장합니다. `sherpa-onnx-pyannote-segmentation-3-0.tar.bz2`의 `model.onnx`는 `segmentation.onnx`로, ERes2Net Base 변환본은 `embedding.onnx`로 저장합니다. [Sherpa segmentation 3.0 릴리스](https://github.com/k2-fsa/sherpa-onnx/releases/tag/speaker-segmentation-models) · [ERes2Net Base 변환본](https://huggingface.co/csukuangfj/speaker-embedding-models/blob/main/3dspeaker_speech_eres2net_base_sv_zh-cn_3dspeaker_16k.onnx)

각 모델 폴더에 SHA-256 체크섬이 담긴 `manifest.json`을 생성합니다.

```sh
npm run pack:models -- .local/model-pack
npm run pack:models -- .local/speaker-model-pack --speakers
```

## 개발 모드 실행

```sh
MEETING_ENGINE_DIR="$PWD/src-tauri/runtime" npm run tauri -- dev
```

개발 모드에서 모델이 필요하다는 안내가 나오면, 전사 모델은 첫 화면의 **모델 팩 선택**, 참여자 분리 모델은 **설정 → 참여자 분리 모델 → 참여자 모델 팩 선택**에서 준비한 폴더를 엽니다.

프런트엔드와 Rust는 각각 `npm run build`, `cargo test --manifest-path src-tauri/Cargo.toml`로 확인할 수 있습니다.

## macOS 메뉴 막대와 편집 검증

메뉴 막대의 표시 설정은 앱의 SQLite 설정에 저장한다. `src-tauri/src/menu_bar.rs`는 배경이 투명한 파형을 macOS 템플릿 이미지로 표시하고, 메인 창과 동일한 녹음 시작·종료 동작에 연결한다. 경과 시간은 백엔드 녹음 상태를 기준으로 표시한다.

- 별도 식별자의 검증 앱에서 메뉴 막대 옵션의 기본값이 꺼져 있는지, 토글이 켜졌다 꺼지는지, 변경값이 SQLite에 저장되는지 확인했다. Rust 테스트에서 녹음 시작, 분·초 및 시·분·초 표시, 저장 재시도 문구를 확인했다. 실제 마이크 녹음 중 메뉴를 열어 둔 상태의 시간 갱신과 종료는 후속 확인 항목이다.
- 예시 회의에서 제목만 비운 경우, 전사 구간 하나를 비운 경우, 제목과 여러 구간을 비운 경우, 다시 채운 경우를 렌더링했다. 입력칸 아래의 안내와 저장 버튼 상태를 확인했다.

## macOS 번들 빌드

```sh
npm run bundle:mac
```

`bundle:mac`은 두 모델 팩의 SHA-256을 검증하고, 엔진과 모델을 동봉한 `src-tauri/target/release/bundle/macos/Sotes.app`을 생성합니다. 기본 모델 팩 경로는 `.local/model-pack`과 `.local/speaker-model-pack`입니다. 다른 경로를 쓸 때는 다음과 같이 지정합니다.

```sh
npm run bundle:mac -- "/absolute/path/to/model-pack" "/absolute/path/to/speaker-model-pack"
```

기존에 사용자가 설치한 팩이 있으면 앱이 그 팩을 우선 사용합니다. 소스 저장소에서는 빌드 산출물, 실행 엔진과 모델 가중치를 제외합니다.
