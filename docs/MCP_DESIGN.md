# NLL 실행기 — MCP 외부 제어 및 자동플레이 설계서

- 작성일: **2026-12-09 (Asia/Seoul)**
- 대상: `deploy/` (Tauri 2 + Rust SQLite + WebView2 `nll-launcher.exe`)
- 목적: AI/MCP 클라이언트가 실행기 제어와 HTML/Canvas 게임 자동플레이를 단일 로컬 포트(`Streamable HTTP`) 및 `stdio` 브릿지로 안전하게 수행하도록 설계한다.

---

## 1. 핵심 아키텍처 — 단일 포트 Leader / Worker 허브

별도 상주 데몬 없이 실행 파일(`nll-launcher.exe`)만으로 다중 실행기 창을 **단일 로컬 포트(기본 `39120`)**에서 통합 제어합니다.

```text
[MCP 클라이언트 (Antigravity / Claude / Cursor / Codex 등)]
  ├─ A. Streamable HTTP: http://127.0.0.1:39120/mcp  (Authorization: Bearer <token>)
  └─ B. stdio 브릿지:    nll-launcher.exe --mcp-stdio [--game-id <id>] [--auto-launch]
                                │
                                ▼
          ┌──────────────────────────────────────────────┐
          │ 창 #1 (Leader / 허브 · :39120 + 내부 Worker포트) │
          │  · 자기 창 대상 도구 직접 실행                     │
          │  · 타 창 target 지정 시 해당 Worker 포트로 포워딩   │
          └──────────────┬──────────────────┬────────────┘
                         │ (Bearer 인증)     │
                         ▼                  ▼
             ┌──────────────────┐  ┌──────────────────┐
             │ 창 #2 (Worker)    │  │ 창 #3 (Worker)    │
             │ 127.0.0.1:<auto> │  │ 127.0.0.1:<auto> │
             └──────────────────┘  └──────────────────┘
```

### 동작 규칙
1. **내부 Worker 포트 + 허브 포트 경합 승격**:
   - MCP가 활성화된 모든 창은 먼저 `127.0.0.1:0`(자동 할당) 내부 Worker 포트를 열고, 데이터 폴더의 `mcp-instances.json`(`mcp-instances.lock` 락 보호 + 생존 PID 정리)에 자신을 등록합니다.
   - 이어서 `127.0.0.1:<hubPort>` 바인딩을 시도합니다. 성공한 창이 허브(Leader)가 되며, 이미 점유 중이면 Worker로 참여합니다.
   - 허브 창이 닫히면 소켓 해제 후 남은 Worker가 백그라운드 주기(1.5초)로 허브 포트를 재바인딩해 **자동 승격(Failover)**합니다.
2. **프라이버시 격리**:
   - `mode == "shortcut"`일 때 일반 실행기/일반 바로가기로 연 창은 MCP 서버도 Worker도 열지 않으므로 MCP 클라이언트에서 보이지 않습니다. `--mcp` 바로가기(또는 수동 세션 활성화) 창만 허브에 연결됩니다.
3. **고유 `--mcp-stdio` 브릿지**:
   - GUI/WebView 초기화 전에 `--mcp-stdio`를 감지하여 즉시 `stdio ↔ POST /mcp` 경량 프록시로 동작합니다.
   - `--auto-launch` 지정 시 활성 허브가 없으면 `current_exe() --mcp`를 백그라운드로 띄운 뒤 연결을 기다립니다.

---

## 2. 설정 스키마, 고급 기능 분리, 바로가기 연동

### Config 확장 (`launcher-config.json`)
```json
{
  "advancedMode": false,
  "mcp": {
    "mode": "off",
    "port": 39120,
    "token": "<32바이트 랜덤 hex>",
    "allowEval": false,
    "allowStorageWrite": false,
    "autoSnapshotOnControl": true
  }
}
```
- `mode`:
  - `"off"`: 사용 안 함 (`--mcp` 인자로 실행해도 UI 안내만 하고 `mode == "off"`면 명시 `--mcp` 플래그에 한해 세션 활성 여부? → 설계: 명시적 `--mcp` CLI 플래그는 세션 단위 MCP 활성화를 허용하되, 위험 권한 `allowEval`·`allowStorageWrite`는 설정 토글이 OFF면 항상 차단).
  - `"shortcut"` *(고급 기능 ON 시 권장)*: `--mcp` 바로가기로 실행한 창에서만 MCP 서버 자동 시작.
  - `"always"`: 모든 실행기 창에서 MCP 서버 자동 시작.

### UI 구성 (`#modal-app-settings`, `#modal-shortcut`, `#mcp-kill-pill`)
1. **앱 설정 (`⚙`)**:
   - 기본 설정(테마 등) 아래에 **고급 기능 (`advancedMode`) 마스터 스위치**(기본 OFF)를 배치합니다.
   - 디버그 모드(로고 5회 클릭 / `Ctrl+Shift+D`)와 완전히 분리됩니다.
   - `advancedMode: true`일 때만 **MCP 외부 제어 및 자동플레이 카드**가 열립니다:
     - 현재 창 상태 배지(`허브 실행 중` / `워커 연결됨` / `비활성`) + `[지금 이 창에서 켜기/끄기]` 버튼
     - 3단 실행 모드 선택 (`사용 안 함` / `MCP 바로가기 실행 시에만` / `항상 자동 시작`)
     - 허브 포트(`39120` 기본), 공유 Bearer 토큰(마스킹·표시·복사·재발급), 클라이언트 설정 복사(`HTTP 설정 복사`, `stdio 설정 복사`)
     - 안전장치 토글: `game_eval 허용`(기본 OFF), `storage_write 허용`(기본 OFF), `자동플레이 시작 전 스냅샷`(기본 ON)
     - MCP 바로가기 원클릭 생성(`런처 (MCP).lnk`, `현재 게임 (MCP).lnk`)
2. **게임 설정 → 바탕화면 바로가기 (`#modal-shortcut`)**:
   - `advancedMode: false`면 바로 `<게임명>.lnk` (게임 아이콘 PNG→ICO 적용)를 생성합니다.
   - `advancedMode: true`면 미리보기 모달을 열어 **① 일반 바로가기** vs **② MCP 모드 바로가기 (`--game-id <id> --mcp`)**를 나란히 미리 보고 선택합니다.
   - MCP 바로가기 아이콘은 Canvas에서 `[256, 64, 48, 32]` 해상도로 게임 아이콘 우하단에 고대비 MCP 배지를 자동 합성한 뒤 Rust에서 멀티해상도 PNG-in-ICO(`shortcut-mcp.ico`)로 저장합니다.
3. **긴급 중지 (Kill Switch, `#mcp-kill-pill`)**:
   - 현재 창에 MCP가 활성화된 동안 우측 하단에 `"MCP 활성 · 일시중지"` 배지를 띄우며, 클릭 또는 `Ctrl+Shift+Pause`로 즉시 모든 쓰기/입력 도구를 차단할 수 있습니다.

---

## 3. 보안 정책
- 모든 리스너는 `127.0.0.1` 루프백 전용으로 바인딩합니다.
- `Origin` 헤더가 포함된 요청은 `http://localhost`, `http://127.0.0.1`, `http://[::1]`(포트 선택) 외에는 HTTP `403`으로 거부해 DNS 리바인딩·웹페이지 CSRF를 차단합니다.
- `Authorization: Bearer <token>` 헤더를 상수 시간 비교로 검증하며, 누락/불일치 시 `401 Unauthorized`를 반환합니다.
- CLI `--mcp`로 실행해도 `allow_eval` / `allow_storage_write` 권한은 반드시 `launcher-config.json`의 토글이 켜져 있어야 동작합니다.
- MCP 첫 인게임 제어 호출(`game_click`, `game_click_xy`, `game_type`, `game_select`, `game_press_key`, `game_eval`) 시 `autoSnapshotOnControl == true`이면 자동으로 `pre-launch` 타임머신 스냅샷을 남깁니다.

---

## 4. MCP 도구 전체 목록 (26종)

모든 런처·인게임·저장소 도구는 선택 파라미터 `target?: string` (`instanceId`, `gameId`, 또는 게임 이름)을 받아 멀티 창을 자유롭게 전환·제어할 수 있습니다.

### ① 멀티 인스턴스 & 권한 (3종)
| 도구 | 설명 | 주요 파라미터 |
| --- | --- | --- |
| `mcp_list_instances` | 연결된 MCP 실행기 창 목록 조회 | — |
| `mcp_select_instance` | 현재 세션 기본 `target` 창 전환 | `target` |
| `mcp_get_capabilities` | 현재 창 권한(`allowEval`, `allowStorageWrite`, `paused`) 및 역할 조회 | `target?` |

### ② 런처 & 스냅샷 제어 (9종)
| 도구 | 설명 | 주요 파라미터 |
| --- | --- | --- |
| `launcher_status` | 현재 게임·실행 여부·볼륨·배율·전체화면·저장 상태 | `target?` |
| `launcher_list_games` | 등록된 게임 목록(ID, 이름, 즐겨찾기, 메모, 플레이시간, 락 여부) | `target?` |
| `launcher_select_game` | 지정 게임 프로필 선택 | `target?`, `gameId` |
| `launcher_launch_game` | 현재 또는 지정 `gameId` 게임 실행 | `target?`, `gameId?` |
| `launcher_refresh_game` | 실행 중 게임 새로고침 | `target?` |
| `launcher_return_to_launcher` | 게임 종료 후 런처 복귀(자동 플러시 + 플레이 시간 저장) | `target?` |
| `launcher_set_audio` | 게임별 볼륨(0~100)·음소거 설정 | `target?`, `volume?`, `muted?` |
| `launcher_set_display` | 화면 배율(`0.5~2.0`) 및 전체화면 설정 | `target?`, `zoom?`, `fullscreen?` |
| `launcher_snapshot` | 타임머신 스냅샷 목록/수동생성/복원 | `target?`, `action: list\|create\|restore`, `snapshotId?` |

### ③ 인게임 관찰 & WebView2 스크린샷 (3종)
| 도구 | 설명 | 주요 파라미터 |
| --- | --- | --- |
| `game_observe` | 가시 텍스트 + 상호작용 요소 목록(`e1, e2...` ref) + `diffOnly` 변경 텍스트 + 에러 로그 | `target?`, `diffOnly?`, `maxTextChars?` |
| `game_screenshot` | **Windows WebView2 `CapturePreview`** 기반 PNG 스크린샷(`image` 콘텐츠) + 좌표 환산 메타데이터(`imageWidth/Height`, `cssWidth/Height`, `dpr`, `zoom`) | `target?` |
| `game_wait` | 특정 텍스트/셀렉터 출현·소멸 또는 DOM 안정화(`idleMs`) 대기 | `target?`, `text?`, `selector?`, `absent?`, `idleMs?`, `timeoutMs?` |

### ④ 인게임 자동플레이 조작 (7종)
| 도구 | 설명 | 주요 파라미터 |
| --- | --- | --- |
| `game_click` | `ref`/`selector`/`text` 요소 클릭 (`observeAfter` 시 안정화 후 새 `observe` 결과 포함) | `target?`, `ref?`, `selector?`, `text?`, `button?`, `clicks?`, `observeAfter?` |
| `game_click_xy` | Canvas/WebGL 좌표 클릭·더블클릭·우클릭·드래그 (`space: "css"\|"image"`) | `target?`, `x`, `y`, `space?`, `imageWidth?`, `imageHeight?`, `button?`, `clicks?`, `dragToX?`, `dragToY?`, `observeAfter?` |
| `game_type` | 입력창에 텍스트 입력 및 선택적 Enter 제출 | `target?`, `ref?`, `selector?`, `text`, `clear?`, `submit?`, `observeAfter?` |
| `game_select` | `<select>` 값 또는 표시 텍스트로 선택 | `target?`, `ref?`, `selector?`, `value?`, `label?`, `observeAfter?` |
| `game_press_key` | 키보드 키 입력(조합키 포함) | `target?`, `key`, `ctrl?`, `alt?`, `shift?`, `meta?`, `observeAfter?` |
| `game_scroll` | 페이지 또는 요소 스크롤 | `target?`, `ref?`, `selector?`, `dx?`, `dy?`, `to?` |
| `game_eval` | *(권한 `allowEval` 필수)* 게임 `iframe` 내부 JS 실행 | `target?`, `script` |

### ⑤ 저장소 조회·제어 (4종)
| 도구 | 설명 | 주요 파라미터 |
| --- | --- | --- |
| `storage_list_keys` | 현재 게임 `localStorage` / `sessionStorage` 키와 바이트 크기 목록 | `target?`, `prefix?` |
| `storage_read_key` | 키 원문 값 조회 (`offset`, `limit` 지원) | `target?`, `key`, `storage?: local\|session`, `offset?`, `limit?` |
| `storage_write_key` | *(권한 `allowStorageWrite` 필수)* 키 저장 | `target?`, `key`, `value`, `storage?: local\|session` |
| `storage_delete_key` | *(권한 `allowStorageWrite` 필수)* 키 삭제 | `target?`, `key`, `storage?: local\|session` |
