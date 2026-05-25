# 🚀 프로젝트 오버마인드 (Overmind) PRD

- **버전**: 2.5 (Grilling + security-review + runtime-review + Claude runtime policy + Symphony review patched)
- **상태**: Spec (구현 착수 가능)
- **작성일**: 2026-05-08
- **변경 이력**:
  - 2.0: 19개 grilling 분기점 결정사항 통합
  - 2.1: 보안/정합성 리뷰 3건 반영 — (a) workflow YAML shell 인젝션 차단, (b) triage 컨테이너 자격 격리 강화, (c) 계정 셀렉터 atomic lease 도입
  - 2.2: 런타임 리뷰 3건 반영 — (d) PID 1 = tini/`--init` 으로 zombie reap, (e) bind mount 명세 명확화 (overlayfs 아님), (f) UID/GID 1000 일관성 강제
  - 2.3: Claude Code tmux 공식 권고 반영 — (g) agent image 내 tmux passthrough/extkeys 설정, (h) attach 시 줄바꿈 fallback 및 terminal notification best-effort 명시
  - 2.4: Claude Code Agent View / agent teams 정책 반영 — (i) Overmind 가 세션/lane/job 의 authoritative scheduler, (j) Agent View/background sessions/agent teams 기본 비활성화, (k) Docker 오버헤드는 warm pool/cache/worker affinity 로 최적화
  - 2.5: Symphony 리뷰 반영 — (l) repo-owned `OVERMIND_WORKFLOW.md` 계약, (m) dispatch 전 reconciliation, (n) job claim 상태, (o) 단일 GitHub Workpad 댓글, (p) lifecycle hooks, (q) Phase 1 SSH-worker smoke 보강

---

## 1. 프로젝트 개요 (Vision)

오버마인드는 개발자가 직접 개입하지 않아도(AFK, Away From Keyboard) AI 에이전트들이 스스로 이슈를 분석하고, 코드를 작성하며, 테스트 및 PR(Pull Request)까지 완료하는 자율형 소프트웨어 엔지니어링 오케스트레이션 시스템입니다.

분산된 사용자 머신을 Tailscale 내부망으로 묶어 **한 마스터(Overmind) + 다수 워커(AFK Worker)** 클러스터로 구성하고, 여러 사용자 계정의 Claude Code / Codex 인증을 라운드 로빈으로 순환하여 토큰 한도를 회피합니다.

---

## 2. 목표 및 가치 (Objectives)

- **완전 자동화**: 자명한 버그 수정 및 기능 구현에서 인간 개입 최소화 (수동 라벨링까지가 사용자 액션의 끝점)
- **자원 최적화**: 분산된 저사양/고사양 머신을 클러스터링, 다중 사용자 계정의 토큰을 균일 소비
- **회복 탄력성(Resilience)**: 워커 장애, 토큰 고갈, 컨테이너 크래시 시에도 zero-loss로 작업 연속성 보장
- **사용자 친화성**: pending 시 Telegram 알림 + Docker attach 한 줄로 개입 가능

---

## 3. 핵심 용어

| 용어 | 정의 |
|------|------|
| **Overmind (마스터)** | 클러스터 관제 노드. RabbitMQ, NFS, Docker registry, webhook 수신, dispatcher, state DB |
| **Worker (AFK 워커)** | 작업 실행 머신. 워커 데몬(Rust) + Docker 컨테이너 lane들 |
| **Lane** | 한 워커 안에서 동시 실행 가능한 단일 작업 슬롯. `max_lanes` 로 컨테이너 동시 한도 제어 |
| **Auth Volume** | NFS 위의 인증 볼륨. 한 사용자(Claude OAuth + Codex OAuth + gh)의 인증 정보 일체 |
| **Project Volume** | NFS 위의 프로젝트 볼륨. bare repo + 레지스트리 캐시 + worktree 디렉토리 |
| **Worktree** | 작업 단위 git worktree. NFS 위에 위치하여 cross-worker 회복 가능 |
| **Phase Group** | Plan / Execute / Verify 3단계. 각 group = 한 컨테이너 = 한 Claude 세션 안의 skill chain |
| **Job** | 한 이슈에 대한 자율 처리의 전체 단위. 3개 phase group으로 구성 |
| **Project Workflow** | 레포 안의 `OVERMIND_WORKFLOW.md`. 프로젝트별 prompt, validation bar, hook, dispatch 정책을 versioning하는 계약 |
| **Workpad** | GitHub 이슈에 유지되는 단일 `## Overmind Workpad` 댓글. 사람/agent handoff용 진행 상태 source of truth |

---

## 4. 아키텍처 개요

```
┌──────────────────────────────────────────────────────────┐
│ GitHub (외부)                                              │
│  └ project repos (.github/workflows/overmind-trigger.yml) │
└──────────────────────────────────────────────────────────┘
            ↑↓ outbound HTTPS only (poll)
┌──────────────────────────────────────────────────────────┐
│ Tailnet (private, no public exposure)                      │
│                                                            │
│  ┌─────────────── Master ──────────────────┐              │
│  │ - Overmind daemon (Rust)                │              │
│  │   - Webhook receiver (8080, tailscale)  │              │
│  │   - Dispatcher / Selector               │              │
│  │   - State DB (SQLite)                   │              │
│  │ - RabbitMQ                              │              │
│  │ - NFS server (/srv/overmind)            │              │
│  │ - Docker registry:2 (5000)              │              │
│  │ - GitHub self-hosted runner             │              │
│  │   (org-level, polls Actions queue)      │              │
│  └─────────────────────────────────────────┘              │
│                                                            │
│  ┌────────── Worker N (Ubuntu / macOS) ──────────┐         │
│  │ - Tailscale (사전 설치, prerequisite)         │         │
│  │ - Worker daemon (Rust, systemd/launchd)        │         │
│  │ - NFS client mounted at /mnt/overmind          │         │
│  │ - Docker / OrbStack / colima                   │         │
│  │ - Lanes (ephemeral containers)                 │         │
│  └────────────────────────────────────────────────┘         │
└──────────────────────────────────────────────────────────┘
```

**통신 채널**:
- 마스터 ↔ 워커: SSH(부트스트랩), RabbitMQ(작업/상태), NFS(공유 스토리지)
- 마스터 ↔ GitHub: outbound only (self-hosted runner가 Actions queue를 poll → 로컬 webhook 호출)
- 마스터 ↔ 사용자: Telegram bot (pending/failed/cooldown 알림)

---

## 5. 클러스터 토폴로지 및 부트스트랩

### 5.1 Prerequisite (사용자 사전 작업)

워커 머신마다 1회:
- Tailscale 설치 + 로그인 (tailnet 가입)
- `overmind` 사용자 생성 + sudoers NOPASSWD
  - **Linux 워커**: `useradd -u 1000 -g 1000 -m -s /bin/bash overmind` — UID/GID 1000 고정 (NFS 권한 일관성)
  - **macOS 워커**: 호스트 사용자 UID 는 무관 (보통 501). 컨테이너가 항상 UID 1000 으로 실행되므로 NFS 측에서 보이는 effective UID 만 일치하면 됨. `/var/overmind/` 로컬 디렉토리만 호스트 사용자가 소유
- 마스터의 SSH public key를 `~/.ssh/authorized_keys` 에 추가
- 인증 볼륨 셋업 시: `claude login`, `codex login`, `gh auth login` 3종 (마스터의 NFS auth 볼륨에서 1회, UID 1000 으로 실행하여 파일 소유자가 1000 이 되도록)

**마스터 측**:
- `overmind` 사용자 UID 1000 으로 생성, NFS export `/srv/overmind/` 의 모든 디렉토리 `chown 1000:1000`
- `/etc/exports` 에서 `no_root_squash` 사용 안 함 (anonuid=1000 또는 idmapd 비활성+numeric UID 매칭)

### 5.2 자동 부트스트랩 (마스터 → 워커)

**트리거**: 마스터 시작 시 모든 `enabled: true` 워커에 SSH 로 실행. idempotent 보장 — 이미 셋업된 노드는 수초 내 종료.

**스크립트 단계**:
1. OS 감지 (Ubuntu / macOS)
2. UID/GID 검증: `overmind` 사용자가 UID 1000 인지 확인. 불일치 시 명확한 에러로 종료 (사용자가 수동 수정 필요)
3. 패키지 설치 분기:
   - **Ubuntu**: apt install docker.io nfs-common git curl jq tini
   - **macOS**: Homebrew install — colima 또는 OrbStack(권장), nfs(macOS 내장), git, gh, tini (Docker `--init` 폴백용)
4. Docker 데몬 (Linux) / colima (macOS) 활성화 + `overmind` 사용자를 docker 그룹 추가
5. `/var/overmind/{build-cache,lanes,state,worktrees-meta}` 영구 디렉토리 생성, `chown 1000:1000`
6. NFS 마운트 등록:
   - **Ubuntu**: `/etc/fstab` 에 `master-nfs:/srv/overmind /mnt/overmind nfs4 _netdev,nfsvers=4.2,hard,intr 0 0`
   - **macOS**: `LaunchAgent` 로 `mount_nfs -o nolocks,nfsvers=3` 부팅 시 실행
   - 마운트 후 `ls -ln /mnt/overmind` 로 UID 1000 표시 확인 (NFS 측 권한 일관성 검증)
7. 워커 데몬 바이너리 SCP (`/usr/local/bin/overmind-worker`)
8. systemd / launchd 서비스 등록 + enable + start
9. 마스터 Docker registry에서 agent 이미지 pull (백그라운드)

**실패 처리**: 단계별 명확한 에러 → Telegram 알림. `enabled=false` 마킹, 수동 개입 대기. 사용자 재시도: `overmind retry-bootstrap worker-XX`.

### 5.3 워커 데몬 책임

- AMQP 큐 구독 (모든 `stage.*` 토픽)
- 컨테이너 spawn / kill / 재시작
- 컨테이너별 `/var/overmind/lanes/{lane-id}/state.json` inotify 모니터링
- 마스터에 `worker.{id}.state` 토픽으로 10초 주기 heartbeat publish
- LRU 빌드 캐시 청소
- 부팅 시 `/var/overmind/state/lanes.json` 으로부터 자가 회복 (Q10 같은-워커 grace recovery)

---

## 6. 컨테이너/Lane 실행 모델

### 6.1 라이프사이클: ephemeral per phase group

한 Job (한 이슈) = 3개 phase group = 3개 ephemeral 컨테이너. 각 group이 끝날 때마다 컨테이너 종료, 다음 group을 위해 마스터가 새 큐 메시지 발행.

```
Job 생성 (master, ready-for-agent 라벨 감지)
  ↓
worktree 생성: /srv/overmind/projects/{p}/worktrees/job-{id}
  ↓
큐 발행: stage.plan
  ↓
워커 픽업 → 컨테이너 spawn (auth volume A 마운트)
  ↓
Plan group 실행 → done → 컨테이너 종료
  ↓
큐 발행: stage.execute (다른 auth volume 라우팅)
  ↓
워커 픽업 → 컨테이너 spawn (auth volume B 마운트)
  ↓
Execute group 실행 → done → 컨테이너 종료
  ↓
큐 발행: stage.verify
  ↓
워커 픽업 → 컨테이너 spawn (auth volume C 마운트)
  ↓
Verify group 실행 → PR 생성 → 컨테이너 종료
  ↓
PR 머지 webhook → worktree 정리 + 프로젝트 볼륨 refresh
```

### 6.2 컨테이너 내부 구조

- **PID 1 = `tini` (또는 `dumb-init`)**, 그 자식으로 tmux 서버, 그 안에 Claude 세션
  - 이유: PID 1 은 고아 자식 reap 의무가 있는데 tmux 는 init 이 아니라 zombie 누적 위험. ephemeral 컨테이너(~12분)라도 TDD 루프가 npm/cargo/pytest 등을 반복 spawn 하므로 안전망 필요
  - Docker 실행 시 `--init` 플래그 사용 (Docker 내장 tini), 또는 이미지에 `tini` 설치 후 ENTRYPOINT 첫 단계로 두기
- 컨테이너 실행 사용자: **`--user 1000:1000`** (UID/GID 고정, NFS 권한 일관성 — §5.1, §7.1 참조)
- tmux 안에 `claude` 인터랙티브 모드 단일 세션
  - Agent image 는 Claude Code 호환 tmux 설정을 반드시 포함:
    ```tmux
    set -g allow-passthrough on
    set -s extended-keys on
    set -as terminal-features 'xterm*:extkeys'
    ```
  - 설정 위치는 컨테이너 내부 `/home/agent/.tmux.conf` 또는 고정 설정 파일(`/etc/overmind/tmux.conf`)이며, 워커 데몬은 tmux 시작 시 이 설정이 적용되도록 보장
  - `allow-passthrough` 는 Claude Code 진행률/터미널 알림 escape sequence 가 tmux 에서 차단되지 않게 하고, `extended-keys` + `extkeys` 는 Shift+Enter 와 Enter 구분을 가능하게 함
  - 단, 사용자 로컬 터미널/SSH/docker exec 체인에 따라 데스크톱 알림과 Shift+Enter 는 best-effort 이므로 Overmind 의 공식 상태 판정은 항상 Stop hook + `state.json`, 공식 통지는 Telegram 기준
- **One lane = one primary Claude Code session** 원칙:
  - Overmind 가 lane/job/stage/account lease/recovery 의 authoritative scheduler 이며, Claude Code Agent View 나 agent teams 는 이 책임을 대체하지 않음
  - Agent container 는 기본 환경에서 `CLAUDE_CODE_DISABLE_AGENT_VIEW=1` 을 설정하고, `CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS` 를 활성화하지 않음
  - `/bg`, `claude --bg`, `claude agents`, agent teams 생성은 기본 금지. 이유: Claude 내부 supervisor, `.claude/jobs/`, `.claude/worktrees/`, 팀/tmux 세션 lifecycle 이 Overmind 의 NFS worktree, state machine, account lease, cooldown, cleanup 모델 밖에서 움직이기 때문
  - 기본 실행 경로에서는 `CLAUDE_CONFIG_DIR` 를 설정하지 않음. Claude Code 의 인증 토큰, 사용자 설정, 세션 기록은 컨테이너의 `~/.claude` 아래에 저장되므로, account auth volume (`auth/{acct}/claude` → `/home/agent/.claude`) 자체가 Claude config root 여야 함
  - 향후 Agent View/background sessions 를 실험적으로 허용할 경우에만 `CLAUDE_CONFIG_DIR` 를 lane-local 경로(`/var/lane/claude-config`)로 격리하고, Overmind 가 생성한 `/work` 밖의 `.claude/worktrees/` 자동 생성은 금지하거나 cleanup 대상에 포함해야 함
- 슈퍼바이저는 **컨테이너 외부의 워커 데몬** (호스트 Rust 프로세스)
- 마운트 (stage 별 selective; `~` = `/home/agent`; **모두 Docker bind mount, overlayfs 사용 안 함**):
  - **인증 (stage 의존)**:
    - `triage` 만:  `auth/{acct}/codex` → `~/.codex` (RW)
    - `plan|execute|verify`: `auth/{acct}/claude` → `~/.claude` (RW), `auth/{acct}/codex` → `~/.codex` (RW), `auth/{acct}/gh` → `~/.config/gh` (RW)
  - `/mnt/project` ← NFS 프로젝트 볼륨 RO (bare repo + pnpm-store)
  - `/work` ← NFS bind: `/srv/overmind/projects/{p}/worktrees/job-{id}/`
  - `/work/node_modules` ← worker-local bind: `/var/overmind/build-cache/{p}/job-{id}/node_modules/`
  - `/work/target`, `/work/.next` 등 ← worker-local bind (언어/툴체인별 화이트리스트)
  - `/var/overmind/lanes/{lane-id}/` bind ← state.json, last-output.txt, heartbeat

  **구체 docker run 형태**:
  ```bash
  docker run --rm --init --user 1000:1000 \
    -e CLAUDE_CODE_DISABLE_AGENT_VIEW=1 \
    --cpus=2 --memory=8g --pids-limit=2048 --tmpfs /tmp:size=2g \
    -v /srv/overmind/auth/account-b/claude:/home/agent/.claude:rw \
    -v /srv/overmind/auth/account-b/codex:/home/agent/.codex:rw \
    -v /srv/overmind/auth/account-b/gh:/home/agent/.config/gh:rw \
    -v /srv/overmind/projects/p1:/mnt/project:ro \
    -v /srv/overmind/projects/p1/worktrees/job-1234:/work:rw \
    -v /var/overmind/build-cache/p1/job-1234/node_modules:/work/node_modules:rw \
    -v /var/overmind/build-cache/p1/job-1234/target:/work/target:rw \
    -v /var/overmind/lanes/lane-3:/var/lane:rw \
    --network overmind-egress-{stage} \
    overmind/agent:latest
  ```

  Docker bind mount 의 **inner-on-outer layering** 동작으로 `/work` 는 NFS, 그 위에 `/work/node_modules` 만 worker-local NVMe 가 덮음 — overlayfs 같은 추가 기술 불필요. NFS small-file I/O 병목은 빌드 산출물 디렉토리만 로컬로 빠지면서 자연스럽게 해소.
- 자원 limit: `--cpus=2 --memory=8g --pids-limit=2048 --tmpfs /tmp:size=2g`
- 호스트 포트 노출 **금지** (기본). 디버깅 시 사용자가 명시적 활성화

### 6.3 슈퍼바이저-에이전트 인터페이스

- 컨테이너 시작 시 워커 데몬이 tmux 세션 안에 Claude 시작 + 단계별 영문 prompt 입력
- Claude 의 Stop hook 이 매 turn 종료 시 `/var/overmind/lanes/{lane-id}/state.json` 갱신:
  ```json
  {
    "stage": "plan",
    "verdict": "done|revise|pending|failed",
    "last_message": "...",
    "last_commit_sha": "...",
    "pr_url": null,
    "pending_reason": null,
    "ts": "2026-05-08T10:00:00Z"
  }
  ```
- 워커 데몬이 inotify 로 즉시 감지 → 마스터에 publish
- 사용자 attach: `ssh worker-XX.tailnet -t "docker exec -it lane-{id} tmux attach"`

---

## 7. 인증 + 라운드 로빈

### 7.1 인증 볼륨 모델

- 한 인증 볼륨 = 한 사용자의 풀 LLM 자격 (Claude OAuth + Codex OAuth + GitHub gh)
- NFS 위에 위치, **자격별 하위 디렉토리 분리**:
  ```
  /srv/overmind/auth/account-{a,b,c,...}/
  ├── claude/    # → 컨테이너 ~/.claude/ (Claude OAuth token + settings + session history)
  ├── codex/     # → 컨테이너 ~/.codex/
  └── gh/        # → 컨테이너 ~/.config/gh/
  ```
- 한 사용자가 여러 LLM 인증을 갖고, 라운드 로빈은 사용자(=auth volume) 단위
- `claude/` 는 토큰 파일만이 아니라 Claude Code 설정과 세션 기록까지 포함하는 계정 자산이다. 따라서 worker-local cache 나 lane-local state 로 복제하지 않고, lease 가 잡힌 단일 컨테이너에만 RW 마운트한다.
- 호스트의 `~/.ssh`, cloud credential 파일, 운영자 개인 홈 디렉토리는 agent container 에 마운트하지 않는다. 필요 권한은 계정별 auth volume, repo-scoped token, 단기 env secret 으로만 전달한다.
- **Stage 별 mount profile 분리** (워커 데몬이 컨테이너 spawn 시 적용):

  | Stage | claude/ | codex/ | gh/ | 설명 |
  |-------|---------|--------|-----|------|
  | `triage` | ❌ | ✅ RW | ❌ | Codex만, GitHub write 권한 0 (prompt injection 공격 표면 차단) |
  | `plan` / `execute` / `verify` | ✅ RW | ✅ RW | ✅ RW | 풀 권한 (commit/push/PR 작성자 = 실제 사용자) |

  Triage 컨테이너는 GitHub 자격을 일체 마운트하지 않음. 평가 시 필요한 issue 본문/코멘트/`.out-of-scope/*.md` 는 마스터가 사전 fetch 후 `.overmind/triage-input.json` 으로 worktree에 commit해서 컨테이너 안에서는 파일시스템 read만으로 접근. 결과 출력은 `.overmind/triage-output.json` (verdict + 라벨 후보 + 코멘트 본문) → 마스터가 자기 PAT으로 적용.

### 7.2 셀렉터 알고리즘 (weighted-LRU + group diversity + atomic lease)

`select_account` 는 **단일 SQLite 트랜잭션 안에서 lease 획득까지 atomic** 으로 수행. 마스터가 단일 프로세스이므로 트랜잭션 한 번이면 두 dispatch 가 같은 계정을 동시에 잡는 race 가 원천 차단됨.

```rust
async fn select_and_lease(
    tx: &mut SqlTx,
    stage: Stage,
    history: &JobHistory,
    lease_owner: LaneId,
) -> Result<Selection> {
    let llm = stage.executor();   // claude | codex
    let now = now_utc();

    // 후보 = enabled + cooldown 만료 + 활성 lease 없음 (active_leases.account_id, llm)
    let candidates: Vec<Account> = sqlx::query_as!(Account, r#"
        SELECT a.*
        FROM accounts a
        WHERE a.weight > 0.0
          AND COALESCE(a.cooldown_until_<llm>, 0) <= $1
          AND NOT EXISTS (
              SELECT 1 FROM active_leases l
              WHERE l.account_id = a.id AND l.llm = $2
          )
    "#, now, llm).fetch_all(&mut **tx).await?;

    if candidates.is_empty() {
        return Ok(Selection::AllInCooldownOrLeased {
            next_available: earliest_release_time(tx, llm).await?,
        });
    }

    // Phase group 다양성 (가능하면 직전 group 계정 회피)
    let to_avoid = history.account_for_previous_group();
    let pool: Vec<&Account> = candidates.iter()
        .filter(|a| Some(&a.id) != to_avoid.as_ref())
        .collect();
    let pool = if !pool.is_empty() { pool } else { candidates.iter().collect() };

    // weighted-LRU
    let chosen = pool.into_iter().max_by_key(|a|
        OrderedFloat(a.weight * a.last_used(llm).age_seconds() as f64)
    ).unwrap();

    // Atomic lease 등록 (동일 트랜잭션 내)
    sqlx::query!(r#"
        INSERT INTO active_leases (account_id, llm, lane_id, started_at, expected_end_at)
        VALUES ($1, $2, $3, $4, $5)
    "#, chosen.id, llm, lease_owner, now, now + Duration::hours(2)).execute(&mut **tx).await?;

    Ok(Selection::Reserved { account_id: chosen.id.clone(), lease_id: ... })
}
```

### 7.3 Lease 생명주기

`active_leases` 테이블 (마스터 SQLite):

| 컬럼 | 의미 |
|------|------|
| `id` | lease PK |
| `account_id` | FK accounts.id |
| `llm` | `claude` / `codex` (한 계정의 두 LLM 은 독립 lease) |
| `lane_id` | 해당 lease 를 사용 중인 lane |
| `started_at` | lease 시작 시각 |
| `expected_end_at` | 예상 종료 시각 (stuck threshold + grace 합산) |
| `released_at` | 해제 시각 (NULL = 활성) |

**해제 조건** (마스터가 release):
- Lane state.json 이 `done` / `failed` / `pending_user` 도달 시 즉시 release
- Lane state 가 `pending_token` (cooldown) → release + cooldown_until 갱신
- Lane heartbeat 이 stuck threshold 초과 → 강제 release + Telegram

**Orphan lease GC** (마스터 백그라운드 잡, 1분 주기):
- `expected_end_at < now AND released_at IS NULL AND lane_id NOT IN (살아있는 lane)` 조건의 lease 강제 해제
- 워커 데몬이 비정상 종료해서 release 못 한 케이스 방어

**Race 방어 결과**:
- 두 dispatch 가 동시 실행 → SQLite WAL 트랜잭션 직렬화 → 한 쪽만 lease 획득 성공
- 다른 쪽은 `AllInCooldownOrLeased` 반환 → `pending_dispatch` 큐로 보류 → 곧 release 되면 재시도
- 동일 NFS 인증 볼륨 동시 마운트 시나리오 자체가 차단됨

### 7.4 Cooldown 처리 (parse-then-fallback)

토큰 고갈 감지 시:
1. Claude/Codex 출력에서 reset 시각 메시지 파싱 시도
2. 파싱 성공 → 정확한 시각으로 cooldown 설정
3. 파싱 실패 → 디폴트 2시간 (설정 가능)

전 계정 cooldown 또는 lease 점유 시: `pending_dispatch` 보류 큐 → 가장 빠른 release/만료 시각에 재시도. 30분 초과 시 Telegram 알림.

Race 분석: 마스터가 단일 프로세스이고 cooldown 테이블의 유일한 writer 이므로, 7.2 의 atomic lease 트랜잭션이 grant 된 시점부터 worker pickup 시점까지 해당 계정의 cooldown 상태는 불변. 별도 spawn-time recheck 불필요. (계정 사용 중 토큰 고갈은 stop hook → `pending_token` → release + cooldown 갱신으로 정상 처리)

---

## 8. 스토리지 계층 (3-tier)

```
NFS (마스터 호스팅, /srv/overmind/)
├── auth/{account-a, account-b, ...}              # 인증 볼륨 (stage 별 selective mount)
│   ├── claude/                                    # → 컨테이너 ~/.claude/  (Plan/Execute/Verify only)
│   ├── codex/                                     # → 컨테이너 ~/.codex/   (모든 stage)
│   └── gh/                                        # → 컨테이너 ~/.config/gh/ (Plan/Execute/Verify only)
├── projects/{p1, p2, ...}/
│   ├── .git/                                      # bare repo (PR 머지마다 마스터 fetch)
│   ├── pnpm-store/                                # 레지스트리 캐시 (PR 머지 시 install로 워밍)
│   └── worktrees/job-{id}/                        # 작업 단위 worktree (zero-loss 회복 핵심)
│       ├── src/, tests/, ...                      # 소스
│       └── .overmind/                             # 메타 (다음 섹션)
└── (동시 read 안전, 머지 시 git fetch는 atomic)

워커 로컬 (/var/overmind/, 영구 디스크)
├── build-cache/{p}/job-{id}/
│   ├── node_modules/                              # NFS overlay 대상, small-file I/O 회피
│   ├── target/, .next/, dist/                     # 언어/툴체인별 overlay 화이트리스트
├── lanes/{lane-id}/                               # 슈퍼바이저-데몬 통신
│   ├── state.json                                 # Stop hook 출력
│   ├── last-output.txt                            # 마지막 메시지
│   └── heartbeat.flag                             # 슈퍼바이저↔데몬 5초 주기
└── state/lanes.json                               # 워커 데몬 영속 상태 (재부팅 회복용)
```

**갱신 흐름** (PR merge webhook 수신 시 마스터 동작):
1. `git fetch --prune origin` (bare repo)
2. lockfile 변경 감지 시 `pnpm install --frozen-lockfile` (staging worktree)
3. 머지된 PR의 worktree 디렉토리 `git worktree remove` + 정리
4. 워커들에 cleanup 메시지 publish (해당 worktree 의 build cache 정리)

---

## 9. 작업 파이프라인 (3 Phase Groups)

각 group = 한 컨테이너 = 한 Claude Code 세션 안의 skill chain. `[STAGE_DONE: ...]` 토큰으로 단계 완료 신호.

### 9.0 Project Workflow 계약 (`OVERMIND_WORKFLOW.md`)

프로젝트별 runtime/prompt 정책은 중앙 `/etc/overmind/config.yaml` 에 박지 않고, 대상 레포의 default branch 에 있는 `OVERMIND_WORKFLOW.md` 로 versioning한다. 중앙 config 는 클러스터/인프라/보안 경계만 담당하고, 프로젝트별 test command, acceptance bar, handoff rule, hook, prompt body 는 repo-owned workflow 가 담당한다.

파일 형식:
- Markdown 파일이며, 선택적 YAML front matter + prompt body 로 구성
- front matter top-level 예시: `dispatch`, `workflow`, `hooks`, `agent`, `validation`
- 알 수 없는 top-level key 는 forward compatibility 를 위해 무시 가능하되, 구현한 extension 은 스키마/기본값/동적 reload 여부를 문서화
- prompt body 는 strict template 으로 렌더링. unknown variable/filter 는 실패 처리하고 조용히 빈 값으로 대체하지 않음

예시:

```md
---
dispatch:
  active_labels: ["ready-for-agent"]
  terminal_labels: ["agent-cancelled", "agent-completed"]
  max_concurrent_jobs: 2
workflow:
  test_command: "pnpm test"
  handoff_label: "needs-review"
hooks:
  after_worktree_create: "pnpm install --frozen-lockfile"
  before_stage_run: null
  after_stage_run: null
  before_worktree_remove: null
agent:
  max_turns_per_stage: 8
validation:
  require_workpad_checklist: true
---
You are working on GitHub issue #{{ issue.number }} in {{ repo.full_name }}.
Follow the Agent Brief and keep the Overmind Workpad current.
```

로드/검증 규칙:
- workflow parse 실패, YAML front matter 타입 오류, template parse 오류는 해당 project 의 신규 dispatch 를 막고 운영자에게 노출
- template render 오류는 해당 job attempt 를 실패 처리
- workflow 변경은 hot-reload 대상. 유효한 reload 는 future dispatch/retry/hook/prompt 에 적용하고, invalid reload 는 last-known-good workflow 를 유지하면서 에러를 노출
- dispatch 전 preflight 로 workflow load/parse/render 가능 여부, private repo 여부, 필수 label/handoff/test 설정, hook timeout 을 검증
- hook 은 worktree cwd 에서 실행하며 timeout 을 가진다. `after_worktree_create` 실패는 worktree 생성 실패로 처리, `before_stage_run` 실패는 stage attempt 실패로 처리, `after_stage_run`/`before_worktree_remove` 실패는 로그로 남기되 cleanup 은 계속 진행

### 9.1 Plan Group (Claude container)

```
Skill chain:
  /superpowers:brainstorming  →  /superpowers:writing-plans  →  /codex:adversarial-review

산출물:
  .overmind/plan.md             # writing-plans output
  .overmind/plan-review.md      # adversarial-review verdict + critique

루프:
  plan-review verdict=revise → 같은 컨테이너 안에서 plan 재작성 → 재review
  N회 초과 시 stage.failed (Telegram 알림)
```

**초기 prompt 템플릿** (영문, 슈퍼바이저가 입력):
```
You are working autonomously on GitHub Issue #{issue_num} in {owner}/{repo}.

Agent Brief (this is the contract):
{agent_brief_comment_body}

Issue body and comments:
{issue_body_and_comments}

Branch: agent/issue-{issue_num}
Worktree: /work

Steps in this session:
0. Read and update the single GitHub issue comment headed "## Overmind Workpad"; do not create duplicate progress comments.
1. Use /superpowers:brainstorming to clarify any ambiguity from the brief.
2. Use /superpowers:writing-plans to write the plan to .overmind/plan.md, then commit and push.
3. Use /codex:adversarial-review to critically review the plan; write verdict (approved|revise) and notes to .overmind/plan-review.md, then commit and push.
4. If verdict is "revise", iterate: revise plan.md, re-run review. Hard stop after 3 iterations.
5. End your final message with [STAGE_DONE: plan_approved] or [STAGE_DONE: plan_failed:reason].
6. If you cannot proceed, end with [OVERMIND_PENDING: <reason>].
```

### 9.2 Execute Group (Claude container, 다른 auth volume)

```
Skill chain:
  /superpowers:executing-plans  →  /codex:review

산출물:
  실제 코드 commits (TDD red→green→refactor 매 단계 push)
  .overmind/code-review.md

루프:
  code-review verdict=revise → execute 단계에서 추가 수정 → 재review
  N회 초과 시 stage.failed
```

**초기 prompt** 요지: "Plan at .overmind/plan.md is approved. Use /superpowers:executing-plans (which uses TDD). After implementation, use /codex:review against the changes since base. Loop on revise. End with [STAGE_DONE: code_approved] or [STAGE_DONE: code_failed]."

### 9.3 Verify Group (Claude container, 다른 auth volume)

```
Skill chain:
  bash: <project-specific test command>  →  /superpowers:receiving-code-review  →  /superpowers:finishing-a-development-branch

산출물:
  .overmind/test-results.txt
  최종 PR (URL 포함)

분기:
  test fail → 마스터가 stage.execute 재발행 (test 결과 첨부)
  receiving-code-review가 추가 변경 권장 → 마스터가 stage.execute 재발행
  test pass + review accepted → finishing-a-development-branch 로 PR 생성
```

### 9.4 Verdict 라우팅 (마스터 dispatcher)

| Stage 결과 | 다음 액션 |
|-----------|-----------|
| `plan: plan_approved` | `stage.execute` 발행 (다른 account 선호) |
| `plan: plan_failed` | Telegram 알림, 작업 종료 |
| `execute: code_approved` | `stage.verify` 발행 |
| `execute: code_failed` | retry_count++, 한도 미만이면 stage.execute 재발행 |
| `verify: test_fail` | stage.execute 재발행 (test 결과 attach) |
| `verify: revise_recommended` | stage.execute 재발행 (review feedback attach) |
| `verify: pr:{url}` | 작업 완료 (Telegram 완료 알림 옵션) |
| 모든 단계: `pending` | 계속 보류, Telegram 알림, 사용자 attach 대기 |
| 모든 단계: `token_exhausted` | 해당 account+llm cooldown 등록, 같은 stage 재발행 (다른 account) |

### 9.5 Workflow 확장성 정책

Phase 2a 의 런타임 동작은 디버깅 가능성을 위해 고정된 Plan → Execute → Verify 파이프라인으로 시작한다. 단, 구현 내부 모델은 하드코딩된 phase branch 가 아니라 `WorkflowSpec` / `StageSpec` 형태여야 한다.

Stage 는 runner provider(Claude/Codex/Gemini/shell), prompt 또는 skill chain, mount profile, network profile, output contract, transition map 을 명시적으로 가진다. 마스터 dispatcher 는 runner 나 skill 의 내부 의미를 해석하지 않고 표준 verdict/output contract 만 해석한다.

이 정책의 목적은 Phase 2a 를 단순하게 유지하면서도 이후 Gemini 리뷰로 교체, Codex 리뷰 skill chain 변경, security review stage 추가 같은 자동화 변경이 dispatcher rewrite 로 번지지 않게 하는 것이다.

상세 설계와 rationale 은 `docs/superpowers/specs/2026-05-15-workflow-extensibility-and-followups.md` 를 canonical 보조 spec 으로 둔다. Phase 2 이후 PRD 또는 slice issue 를 만들 때는 이 spec 과 `docs/superpowers/specs/README.md` 를 먼저 읽어야 한다.

### 9.6 Follow-up issue 처리

Agent 는 GitHub follow-up issue 를 직접 생성하지 않는다. Agent 는 stage output 에 구조화된 follow-up request 를 남기고, 마스터가 GitHub issue 생성, dependency linking, Workpad 갱신, parent job 상태 전이를 소유한다.

Follow-up 은 두 종류다:
- `blocking`: parent job 이 완료되기 전에 선행 작업이 필요하다. 마스터는 parent 를 blocked 로 표시하고 dependency 가 해결될 때까지 dispatch 대상에서 제외한다.
- `non_blocking`: parent job 은 PR 까지 진행 가능하지만 후속 개선/정리가 필요하다. 마스터는 follow-up issue 를 만들고 Workpad 에 링크한다.

이 정책은 Workpad 와 reconciliation loop 를 source of truth 로 유지하기 위한 것이다. Follow-up request 의 세부 schema 는 `docs/superpowers/specs/2026-05-15-workflow-extensibility-and-followups.md` 를 따른다.

---

## 10. Triage 워크플로

### 10.1 Triage 스킬 자체 의사결정 (외부 정책 불필요)

`triage` 스킬은 5상태 머신:
- `needs-triage` — 평가 필요
- `needs-info` — reporter 추가 정보 대기
- `ready-for-agent` — AFK 픽업 대상 ★
- `ready-for-human` — 사람 구현 필요
- `wontfix` — 처리 안 함

오버마인드는 별도 confidence/risk 게이트 정책 안 둠. 스킬이 직접 결정. 사용자가 보수적으로 가려면 라벨을 직접 검토 후 부착(스킬 결과 무시).

### 10.2 Triage 흐름

```
GitHub: issues.opened
  ↓ self-hosted runner forwards to master webhook
master:
  - 자기 PAT으로 issue 본문 + 모든 코멘트 + .out-of-scope/*.md fetch
  - .overmind/triage-input.json 으로 ephemeral worktree에 commit
  - enqueue stage.triage
  ↓
워커 픽업 → Codex 컨테이너 spawn:
  - 인증 볼륨에서 codex/ 만 선택 마운트 (claude/, gh/ 미마운트)
  - 네트워크 egress 화이트리스트: api.openai.com, tailnet only (github.com 차단)
  ↓
Codex 가 /triage 실행 (수정된 prompt: "Use .overmind/triage-input.json for issue context.
  Do NOT call gh CLI; output decision to .overmind/triage-output.json.")
  ↓
컨테이너 종료 → 워커 데몬이 .overmind/triage-output.json 을 마스터에 publish
  ↓
마스터가 자기 PAT으로:
  - 라벨 적용 (canonical → 프로젝트별 매핑된 실제 라벨)
  - 코멘트 작성 (Agent Brief / needs-info / wontfix 등 — 스킬 출력 본문)
  ↓
ready-for-agent 라벨 부착 시:
  - Agent Brief 코멘트 → .overmind/agent-brief.md 로 commit (worktree 생성과 함께)
  - stage.plan 큐 발행
```

**격리 enforcement** (defense in depth):
1. **Mount-level**: 워커 데몬이 `gh/` 디렉토리를 컨테이너에 bind mount하지 않음. 컨테이너 안에 `~/.config/gh/` 자체가 존재하지 않으므로 `gh` 명령은 인증 안 된 상태 → write API 호출 시 401
2. **Network-level**: Docker network 정책으로 `api.github.com`, `github.com` egress 차단. 컨테이너의 outbound 가능 도메인 = OpenAI API + tailnet only
3. **Prompt-level**: 시스템 prompt에서 명시적으로 `gh` 사용 금지. (3중 방어, 위 둘이 무력화돼도 의도 어긋남 감지 가능)

### 10.3 needs-info Round-trip

- `needs-info` 라벨 부착된 이슈에 reporter 코멘트 추가 → master webhook 수신
- 마스터가 stage.triage 재발행 (Codex가 새 정보 평가, 재라벨)

---

## 11. GitHub 통합 (Self-hosted Runner)

### 11.1 외부 노출 0 모델

마스터는 Tailscale 내부망에 있어 GitHub 외부 IP가 직접 도달 불가. **Self-hosted runner**가 outbound HTTPS로 Actions queue를 poll하고, 트리거된 워크플로가 마스터의 Tailscale 내부 endpoint를 호출.

```
프로젝트 repo .github/workflows/overmind-trigger.yml:

on:
  issues: { types: [opened, labeled, unlabeled, closed, reopened] }
  pull_request: { types: [closed] }
  issue_comment: { types: [created] }

jobs:
  forward:
    runs-on: [self-hosted, overmind-trigger]
    steps:
      - env:
          OVERMIND_SECRET: ${{ secrets.OVERMIND_SECRET }}
          EVENT_NAME: ${{ github.event_name }}
          EVENT_ACTION: ${{ github.event.action }}
          EVENT_REPO: ${{ github.repository }}
          PAYLOAD: ${{ toJSON(github.event) }}
        run: |
          # Pass payload through env var + stdin to avoid shell injection from
          # issue/comment content (titles/bodies may contain quotes, newlines, etc.).
          # NEVER interpolate ${{ toJSON(...) }} directly into a shell command.
          printf '%s' "$PAYLOAD" | curl -fSs -X POST http://localhost:8080/webhook \
            -H "X-Overmind-Secret: $OVERMIND_SECRET" \
            -H "X-Overmind-Event: $EVENT_NAME" \
            -H "X-Overmind-Action: $EVENT_ACTION" \
            -H "X-Overmind-Repo: $EVENT_REPO" \
            -H "Content-Type: application/json" \
            --data-binary @-
```

**보안 주의**: GitHub Actions 템플릿(`${{ ... }}`)은 shell parsing **이전**에 치환되므로 `-d '${{ toJSON(github.event) }}'` 은 issue 본문에 `'` 가 포함된 즉시 깨지고, 최악의 경우 self-hosted runner에서 임의 명령 실행으로 이어짐. 모든 사용자 제어 가능 값은 env 변수 → 변수 확장 → stdin 으로만 전달.

- Runner 등록은 **org-level** (한 번 등록, 모든 org repo 공유)
- Runner 호스트는 마스터 머신 (자율 작업 컨테이너와 격리 위해 워커에 두지 않음)
- 5분마다 reconciliation polling (Actions/runner 장애 대비)

### 11.2 신규 프로젝트 자동 셋업

마스터가 PAT으로 자동 처리:
1. `.github/workflows/overmind-trigger.yml` 자동 PR 생성 (또는 default branch에 직접 commit)
2. `OVERMIND_SECRET` 자동 생성 → repo secrets API 등록
3. 사용자 PR 머지 시 즉시 활성

대안 (수동 선호 시): `overmind setup-repo owner/proj` 명령 출력 → 사용자 1회 실행.

### 11.3 GitHub 접근 권한 분리

| 액터 | 권한 보유 | 강제 메커니즘 | 용도 |
|------|----------|--------------|------|
| 마스터 | PAT (secrets.env) | secrets.env, OS 권한 | webhook 검증, 라벨 부착, 이슈/코멘트 fetch, 프로젝트 볼륨 refresh, workflow YAML 자동 배포 |
| Triage 컨테이너 | **없음** | (1) auth volume 의 `gh/` 미마운트 (2) Docker network egress 정책으로 `*.github.com` 차단 (3) prompt 명시 금지 | 평가 결과 JSON만 파일시스템에 출력 → 마스터가 적용 |
| Agent-work 컨테이너 (Plan/Execute/Verify) | 사용자 본인의 gh 인증 (auth volume `gh/`) | 풀 마운트 | commit/push/PR 작성 (작성자 = 실제 사용자, 감사 추적 깔끔) |

**Public repo 절대 금지** — self-hosted runner의 외부 PR 악성 워크플로 위험. 설정파일에서 private repo 검증 강제.

---

## 12. 헬스체크와 회복

### 12.0 Job claim 상태와 reconciliation

Lane 상태는 컨테이너 실행 상태이고, Job claim 상태는 이슈 단위 scheduling 상태다. 마스터는 job claim 의 단일 writer 이며, dispatch/retry/reconciliation 은 이 상태를 기준으로 중복 실행을 막는다.

| 상태 | 의미 |
|------|------|
| `unclaimed` | 실행/재시도 예약 없음 |
| `claimed` | dispatch 예약됨. 아직 lane 실행 전일 수 있음 |
| `running` | lane 에서 stage 실행 중 |
| `retry_queued` | retry timer 가 예약됨 |
| `released` | terminal/cancelled/ineligible 또는 완료로 claim 해제 |

마스터 poll tick 순서:
1. running jobs 의 GitHub issue/PR/label 상태 refresh
2. terminal/cancelled/ineligible job 은 lane 중지 + 필요 시 worktree cleanup + `released`
3. stuck/timeout/retry 대상 job 처리
4. workflow preflight validation
5. 신규 candidate issue fetch/sort
6. `claimed`/`running`/`retry_queued` 가 아닌 eligible issue 만 dispatch

후보 정렬은 프로젝트 workflow 가 override 가능하되 기본값은 priority label, 오래된 issue, issue number 순서다. blocker label 또는 dependency link 가 active 인 이슈는 dispatch 하지 않는다.

### 12.1 Lane 상태 머신

| 상태 | 정의 | 회복 액션 | 사용자 통지 |
|------|------|-----------|------------|
| `idle` | 작업 없음 | – | – |
| `setup` | 컨테이너 spawn 중 | 5분 초과 시 setup 실패 | – |
| `working` | AI 실행 중 | – | – |
| `pending_user` | 사용자 입력 요청 (`[OVERMIND_PENDING]`) | lane 점유 유지 | **Telegram + attach 명령** |
| `pending_token` | 토큰/크레딧 한도 도달 | 해당 (account, llm) cooldown 등록 → 큐 재발행 (다른 account) → lane idle | 알림 없음 (자동) |
| `crashed_silent` | 컨테이너 살아있지만 슈퍼바이저 무응답 (15s) | 워커 데몬이 `docker kill` → 같은 worktree에 재spawn | – |
| `crashed_hard` | 컨테이너 exit (비정상) | 워커 데몬이 같은 worktree에 새 컨테이너 spawn | – |
| `stuck` | 30분 무진척 (commit/AI output 없음) | 강제 종료 + 큐 재발행 | **Telegram** |
| `done` | 단계 완료 (verdict 포함) | 다음 단계 큐 발행 또는 작업 완료 | (옵션) |
| `failed` | 재시도 한도(3회) 초과 | 큐 제거 | **Telegram** |

### 12.2 워커/호스트 상태

| 상태 | 정의 | 회복 액션 |
|------|------|-----------|
| `online` | heartbeat 정상 (last_seen < 30s) | – |
| `daemon_dead` | 호스트 ping은 OK, 데몬만 죽음 | systemd/launchd 재시작 → 실패 시 Telegram |
| `host_unreachable` | 30s stale, Tailscale ping 실패 | Grace 5분 → 다른 워커로 hard failover |
| `degraded` | 디스크 < 10GB / 메모리 부족 | 신규 라우팅 중단, 기존 작업 진행 허용 |

### 12.3 2-tier 하트비트

**컨테이너 슈퍼바이저 → 워커 데몬** (호스트 내부, 5초 주기)
- 채널: `/var/overmind/lanes/{lane-id}/heartbeat.flag` mtime
- 데몬이 미수신 15초 → `crashed_silent` 판정

**워커 데몬 → 마스터** (Tailscale, 10초 주기)
- 채널: RabbitMQ `worker.{id}.state` 토픽
- 페이로드: 모든 lane 상태 + 호스트 메트릭(cpu/mem/disk) + 사용 중 account
- 마스터 미수신 30초 → grace 5분 진입 → 만료 시 hard failover

### 12.4 Zero-Loss 회복 (NFS worktree 의 핵심 가치)

worktree 가 NFS에 있으므로 어떤 회복 시나리오에서도 진척 손실 없음:

| 시나리오 | 새 컨테이너 위치 | 손실 |
|----------|------------------|------|
| 토큰 고갈 | 같은/다른 워커 | 없음 (uncommitted 포함) |
| 컨테이너 크래시 | 같은 워커 (워커 데몬이 재spawn) | 없음 |
| 워커 호스트 영구 다운 | 다른 워커 | 없음 (build cache만 한 번 재생성) |
| Grace window 중 워커 복귀 | 같은 워커 | 없음 + build cache 보존 |
| NFS 다운 | 클러스터 전체 다운 (수용된 SPOF) | git push 까지의 commit 까지 |

**컨텍스트 재구성** (새 컨테이너 진입 시):
- 슈퍼바이저가 `.overmind/state-history.jsonl` 읽기
- `git log origin/agent/issue-{n}` 으로 이전 진척 확인
- 영문 컨텍스트 prompt 추가:
  ```
  [Recovery context] This job was interrupted at stage {X} due to {reason}.
  Read .overmind/state-history.jsonl for previous progress.
  Existing commits on origin/agent/issue-{n} represent prior work.
  Continue from where it left off. Do NOT restart from scratch.
  ```

### 12.5 회복 트리거 매트릭스

| 신호 | 임계값 | 1차 (Grace) | 2차 (Hard failover) |
|------|--------|------------|---------------------|
| 워커 stale | 30s 미수신 | recoverable_local 마킹, Telegram 안내 | 5분 만료 시 큐 재발행 |
| Lane crashed | 즉시 | 워커 데몬 자체 재spawn | – |
| Lane stuck | 30분 무진척 | – | Telegram + 강제 종료 + 큐 재발행 |
| Lane state=pending | – | 점유 유지, 큐 재발행 안 함 | – |
| Lane done | 즉시 | 다음 단계 발행 또는 완료 | – |
| Lane failed (재시도 가능) | 즉시 | retry_count++, 한도 미만 시 재발행 | 한도 초과 시 Telegram + 종료 |
| 디스크 < 10GB | 임계 도달 | 신규 라우팅 중단 | – |

---

## 13. Pending 상태 및 사용자 통지

### 13.1 감지 (A+C 조합)

**A. 슈퍼바이저 + 출력 신호 파싱**
- 시스템 prompt 에 "막히면 마지막 메시지에 `[OVERMIND_PENDING: <reason>]` 출력 후 종료" 강제
- Stop hook이 마지막 메시지 분석:
  - PR URL 있음 → `done`
  - `[STAGE_DONE: ...]` 있음 → 해당 verdict
  - `[OVERMIND_PENDING: ...]` 있음 → `pending_user`
  - 토큰 에러 패턴 매칭 → `pending_token`
  - 분류 불가 → 보수적 `pending_user`

### 13.2 Telegram 통지 (사용자 공식 채널)

```
🟡 Issue #42 (proj-one) — 입력 필요
이유: "test framework 결정 필요"
Lane: worker-02 / lane-3
Attach: ssh worker-02.tailnet -t "docker exec -it lane-3 tmux attach"
Detach: Ctrl+b d
Cancel: GitHub 이슈에 'agent-cancelled' 라벨 부착
```

- 설정: `notifications.telegram.bot_token_env`, `chat_id_env` (secrets.env)
- 통지 트리거: `pending_user`, `stuck`, `failed`, `host_unreachable`, all-cooldown 30분 초과
- 자동 복구 시나리오(`pending_token`, `crashed_*`, grace 내 회복)는 통지 안 함

### 13.2.1 GitHub Workpad 댓글

각 GitHub 이슈에는 마스터가 관리하는 단일 `## Overmind Workpad` 댓글을 유지한다. Agent 는 이 댓글을 읽고 갱신하되, 진행 상황용 top-level 댓글을 새로 만들지 않는다.

Workpad 용도:
- Plan / Acceptance Criteria / Validation / Notes / Blockers 를 사람과 agent 가 공유
- recovery 시 `.overmind/state-history.jsonl` 과 함께 읽어 이전 진행을 재구성
- pending_user, validation evidence, PR feedback resolution 을 한 곳에 축적
- 완료 전 `require_workpad_checklist=true` 이면 acceptance/validation 체크리스트가 모두 반영되어야 handoff 가능

기본 템플릿:

```md
## Overmind Workpad

### Plan
- [ ] ...

### Acceptance Criteria
- [ ] ...

### Validation
- [ ] ...

### Notes
- ...

### Blockers
- None
```

### 13.3 사용자 attach UX

- tmux 안의 Claude 세션 그대로 진입
- 컨테이너 내부 tmux 는 Claude Code 호환 설정(`allow-passthrough`, `extended-keys`, `xterm*:extkeys`)으로 실행되어야 함
- Shift+Enter 줄바꿈은 사용자 로컬 터미널 설정에 의존할 수 있으므로, 공식 fallback 으로 `Ctrl+J` 또는 `\` 입력 후 Enter 를 안내
- Claude Code `/terminal-setup` 이 필요한 로컬 터미널에서는 tmux/컨테이너 안이 아니라 사용자의 호스트 터미널에서 실행해야 함
- 사용자 입력 후 detach (Ctrl+b d) → Claude 자동 재개 → Stop hook 다시 발화
- pending 24h 초과 시 자동 cancel (Telegram + `agent-cancelled` 라벨)

---

## 14. 자원 격리

### 14.1 네트워크
- **호스트 포트 노출 금지** (기본): 컨테이너는 자체 network namespace, 내부 localhost 격리
- 4개 lane 동시에 dev-server localhost:3000 띄워도 충돌 없음
- 디버깅 시 사용자 명시적 활성화 (config flag)
- **Stage 별 outbound egress 화이트리스트** (Docker network 정책 또는 호스트 iptables NAT 룰):

| Stage | 허용 outbound | 차단 |
|-------|--------------|------|
| `triage` | `api.openai.com`, tailnet (마스터 NFS/AMQP) | `*.github.com`, `*.anthropic.com`, 기타 |
| `plan` / `execute` / `verify` | `api.anthropic.com`, `api.openai.com`, `*.github.com`, tailnet, 패키지 레지스트리 (`registry.npmjs.org`, `crates.io`, `pypi.org` 등) | 기타 (DNS rebind 방지) |

목적: prompt injection 또는 의도 일탈 시 데이터 유출/외부 호출 표면 축소.
`--dangerously-skip-permissions` 같은 무인 실행 모드는 이 네트워크 제한, 비루트 `agent` 사용자, stage 별 auth mount profile, private repo 강제가 모두 적용된 컨테이너에서만 허용한다.

### 14.1.1 Claude Code managed settings

- Agent image 는 `/etc/claude-code/managed-settings.json` 을 포함할 수 있다. 이 파일은 컨테이너 내 모든 Claude Code 세션에 적용되는 조직/클러스터 정책 계층이며, 사용자 auth volume 의 `~/.claude` 설정보다 우선한다.
- 기본 정책 후보:
  - Agent View/background sessions/agent teams 비활성화 정책과 일치하도록 bypass/agent 관련 실험 기능을 명시적으로 잠근다.
  - 원격 측정/오류 보고/자동 업데이트 정책은 이미지 빌드 재현성과 운영 보안 요구에 맞춰 고정한다.
- repo-owned `OVERMIND_WORKFLOW.md` 는 프로젝트별 prompt/runtime/hook/validation 계약을 담당하고, managed settings 는 Claude Code 실행 환경의 전역 안전장치만 담당한다.

### 14.2 CPU/메모리/PID
- `--cpus=2 --memory=8g --memory-swap=8g --pids-limit=2048` (lane 별 default)
- 워커별/프로젝트별 override 가능 (Q11 config)
- OOM 발생 → `crashed_hard` → 자동 회복

### 14.3 디스크
- Job 종료 시 즉시 build-cache 디렉토리 정리
- 매시간 LRU 청소 (사용량 80% 초과 시 가장 오래된 디렉토리부터)
- 90% 초과 시 신규 라우팅 중단 + Telegram

### 14.4 tmpfs
- `/tmp:size=2g` 메모리 디스크 (메모리 quota 안에 포함)

### 14.5 GPU (opt-in)
- 워커 설정에 `gpu: true`, 컨테이너에 `--gpus=all`
- 큐 메시지에 `requires_gpu: true` 매칭

### 14.6 컨테이너 시작 오버헤드 최적화

Agent View/background sessions 로 컨테이너 하나 안에 여러 Claude 세션을 몰아넣는 방식은 기본 전략으로 사용하지 않음. 컨테이너 수는 줄지만 stage 별 권한, account lease, 네트워크 격리, worktree 회복, pending/cleanup 판정이 Claude 내부 supervisor 로 분산되어 운영 불확실성이 커진다.

오버헤드 최적화는 Overmind 통제권을 유지하는 방식으로 단계적 적용:
- Agent image pre-pull 및 레이어 최적화
- worker-local build cache (`node_modules`, `target`, `.next`, `dist`) 유지
- 같은 job 의 다음 stage 를 가능하면 같은 worker 에 배치하는 worker affinity
- idle 상태의 pre-warmed container pool (opt-in): 컨테이너 격리와 lane 단위 state ownership 은 유지하되 spawn latency 만 줄임
- 장기 실험 옵션: 같은 job 의 plan→execute→verify 를 하나의 컨테이너에서 이어가는 mode. 단, stage 별 account diversity/lease/권한 분리가 약해지므로 기본값 금지

---

## 15. 설정 스키마

### 15.1 `/etc/overmind/config.yaml`

```yaml
master:
  bind_addr: "0.0.0.0:8080"
  nfs_export: "/srv/overmind"
  rabbitmq_url: "amqp://localhost:5672"
  database_url: "sqlite:///var/overmind/state.db"
  docker_registry: "localhost:5000"

workers:
  - id: worker-01
    host: worker-01.tailnet.ts.net
    ssh_user: overmind
    os: ubuntu                          # ubuntu | macos
    max_lanes: 4
    enabled: true
    lane_resources:
      cpus: "2"
      memory: "8g"
  - id: worker-02
    host: worker-02.tailnet.ts.net
    ssh_user: overmind
    os: macos
    max_lanes: 2
    enabled: true

accounts:
  - id: account-a
    volume_path: /srv/overmind/auth/account-a
    weight: 1.0
    cooldown_default_hours: 2
  - id: account-b
    volume_path: /srv/overmind/auth/account-b
    weight: 1.0
  - id: account-c
    volume_path: /srv/overmind/auth/account-c
    weight: 0.5

projects:
  - id: p1
    repo: "owner/project-one"
    visibility: private                 # private 강제 (public repo 차단)
    volume_path: /srv/overmind/projects/p1
    default_branch: main
    workflow_file: "OVERMIND_WORKFLOW.md"
    test_command: "pnpm test"
    overlays: [node_modules, .next, dist]
    triage:
      enabled: true
      labels:
        ready_for_agent: "ready-for-agent"
        ready_for_human: "needs-human"
        needs_info: "needs-info"
        wontfix: "wontfix"
        needs_triage: "needs-triage"
        in_progress: "agent-working"
        pending_user: "agent-pending"
        completed: "agent-completed"
        cancelled: "agent-cancelled"
    max_concurrent_jobs: 2
    workflow_reload:
      enabled: true
      invalid_reload: keep_last_good     # keep_last_good | block_dispatch

policies:
  grace_window_seconds: 120
  heartbeat_interval_seconds: 10
  stale_threshold_seconds: 30
  stuck_threshold_minutes: 30
  max_retries_per_job: 3
  pending_timeout_hours: 24

notifications:
  telegram:
    bot_token_env: TELEGRAM_BOT_TOKEN
    chat_id_env: TELEGRAM_CHAT_ID
    notify_on:
      - pending_user
      - stuck
      - failed
      - host_unreachable
      - all_accounts_cooldown
```

### 15.2 `/etc/overmind/secrets.env`

```
TELEGRAM_BOT_TOKEN=...
TELEGRAM_CHAT_ID=...
GITHUB_TOKEN=...                        # PAT or GitHub App token
RABBITMQ_PASSWORD=...
```

### 15.3 Hot-reload

- **Hot-reloadable**: workers, accounts, projects, policies (SIGHUP), project `OVERMIND_WORKFLOW.md` future dispatch/retry policy
- **Restart-required**: master.bind_addr, nfs_export, rabbitmq_url, database_url
- invalid workflow reload 는 프로세스를 죽이지 않고 last-known-good workflow 를 유지하며 신규 dispatch 를 차단하거나 설정된 정책에 따라 keep-last-good 으로 운영

---

## 16. 로드맵

### Phase 1 — Cluster Foundation (1-2주)

**목표**: 마스터-워커 인프라 통신 검증.

**산출물**:
- 마스터: config 로더, SSH bootstrap 오케스트레이터, RabbitMQ + NFS server, Docker registry:2
- 워커 데몬 (Rust): heartbeat publisher, 컨테이너 spawner
- 부트스트랩 스크립트 (Ubuntu only)
- Worker container spawner 는 Phase 1 의 hello-world 만 실행하더라도 env vars, bind mounts, user/group, `--init`, resource limits, deterministic lane-local directory 를 받을 수 있는 구조
- **검증**:
  - **Phase 1 종료 기준**: `overmind verify-phase-1` 가 모든 워커에 대해 exit 0 ⇔ Phase 1 done.
  - `overmind submit-test-job --worker local` → 로컬 워커가 hello-world 컨테이너 실행 → exit/status/heartbeat 흐름 확인
  - `overmind submit-test-job --worker ssh://worker-01` → SSH 워커에 동일 작업 실행
  - CI/로컬 smoke 에서는 docker compose 로 disposable SSH worker 2대를 띄워 실제 SSH transport 를 검증
  - Fresh Ubuntu VM smoke 는 별도 manual gate 로 유지

### Phase 2 — AFK Agent Cluster (4-6주, 4 sub-milestones)

진정한 AFK 가치 제공이 목표. **Public MVP의 종착점**.

**Phase 2 PRD 작성 입력**:
- `to-prd` 또는 이슈 분해 작업으로 Phase 2 를 다시 구체화할 때는 `Brainstorming.md` 뿐 아니라 `docs/superpowers/specs/README.md` 와 `docs/superpowers/specs/2026-05-15-workflow-extensibility-and-followups.md` 를 required reference 로 읽는다.
- Phase 2a 는 Plan → Execute → Verify 고정 런타임을 유지하되, 구현 타입과 dispatcher contract 는 향후 workflow/stage 확장을 막지 않는 형태로 설계한다.
- Phase 2 이후 follow-up issue, review provider 교체, skill chain 변경은 PRD §9.5/§9.6 의 contract 를 기준으로 slice 를 자른다.

**2a — Single-Account Pipeline (1-2주)**
- 인증/프로젝트 볼륨 + worktree NFS 마운트
- repo-owned `OVERMIND_WORKFLOW.md` load/validate/render + last-known-good reload
- GitHub `## Overmind Workpad` 단일 댓글 생성/갱신
- Agent 컨테이너 이미지 (Claude+Codex+표준 플러그인)
- tmux + Claude 세션 호스팅, Claude Code 호환 tmux 설정(`allow-passthrough`, `extended-keys`, `xterm*:extkeys`), PID 1 init(`--init`/tini), 외부 슈퍼바이저
- Agent View/background sessions/agent teams 기본 비활성화. 한 lane 은 정확히 하나의 primary Claude Code 세션만 호스팅
- 3 phase group 큐 + skill chain 슈퍼바이저 (영문 prompt)
- self-hosted runner 수동 셋업
- 수동 ready-for-agent → Plan/Execute/Verify → PR
- **검증**: 라벨링 후 12분 내 PR

**2b — Multi-Account Round Robin (1-1.5주)**
- Cooldown 테이블 + weighted-LRU 셀렉터
- 토큰 고갈 감지 (parse-then-fallback)
- Phase group 다양성 라우팅
- All-cooldown 보류 큐 + Telegram

**2c — Recovery + Pending (1-1.5주)**
- Lane 상태 머신 + 2-tier heartbeat
- Job claim 상태(`claimed`/`running`/`retry_queued`/`released`) + reconciliation-first dispatch loop
- Grace window same-worker 회복
- Zero-loss 재개
- Pending 감지 + Telegram attach 가이드

**2d — Ubuntu Hardening + Measurement (1주)**
- Phase 2d PRD: `docs/superpowers/specs/2026-05-25-phase-2d-ubuntu-hardening.md` (locks Ubuntu-only scope; macOS is OUT OF SCOPE per ADR-0001 D1)
- 자원 격리 (cgroupv2 cpu/memory/pids + tmpfs) — `LaneResourceLimits`, #99
- 빌드 캐시 + 디스크 청소 정책 (LRU + age+size, protected paths) — `BuildCacheCleanupReport`, #100
- Dispatch 디스크 압박 가드 (옵트인 cleanup 후 hold/allow) — `DiskPressureGuardEvidence`, #101
- 컨테이너 시작 오버헤드 측정 (opt-in harness, JSON evidence) — `StartupMeasurementRun`, #102
- Warm pool feasibility 결정 (ADR-0001 D6 기준 → defer/reject/promote-to-Phase-4) — #103
- Acceptance smoke (opt-in, `scripts/test/slice104_e2e.sh`, `OVERMIND_E2E=1`) — exercises #99-#102 via fakes — #104

### Phase 3 — Triage Automation + Multi-Project (1-2주)

- Triage 큐 + Codex 컨테이너
- Agent Brief 추출 → `.overmind/agent-brief.md`
- 다중 프로젝트 + 프로젝트별 라벨 매핑
- PR 머지 → 프로젝트 볼륨 refresh
- Workflow YAML 자동 배포
- 동시성 제한 + 우선순위 큐

### Phase 4 — Operational Polish (시간 무제한)

- 웹 대시보드
- Agent View UX 를 참고한 lane 목록/peek/reply/attach/stop/respawn TUI 또는 dashboard
- 컨테이너 warm pool 정식화 (Phase 2d 측정 결과가 유효할 경우)
- Telegram 양방향 명령
- Prometheus 메트릭
- GPU opt-in
- 마스터 자체 업데이트 자동화

---

## 부록 A. 큐 토픽

```
stage.triage              # Codex /triage 평가
stage.plan                # Plan group (Claude)
stage.execute             # Execute group (Claude)
stage.verify              # Verify group (Claude)
worker.{id}.state         # 워커 → 마스터 heartbeat
project.{id}.refresh      # 마스터 내부 프로젝트 볼륨 갱신 트리거
control.cleanup           # 마스터 → 워커 cleanup 명령
```

우선순위 (priority queue): triage(10) > stage.*(5) > retry(1)

## 부록 B. `.overmind/` 디렉토리 규약

```
.overmind/
├── job.json                    # job_id, claim_state, account_history, retry_count (master 발행 시 생성)
├── issue.json                  # GitHub 이슈 페이로드 전체
├── workflow.json               # 렌더링에 사용된 OVERMIND_WORKFLOW.md config snapshot
├── agent-brief.md              # /triage 가 생성한 Agent Brief 코멘트 (contract)
├── plan.md                     # Plan group 산출물
├── plan-review.md              # adversarial-review verdict + critique
├── code-review.md              # Codex code review verdict
├── test-results.txt            # Verify group 의 test 결과
└── state-history.jsonl         # append-only 단계 진행 로그
```

## 부록 C. State.json 스키마 (lane → 데몬 통신)

```json
{
  "stage": "plan|execute|verify|triage",
  "verdict": "done|revise|pending|failed|null",
  "sub_verdict": "plan_approved|code_approved|test_pass|test_fail|...",
  "last_message": "...",
  "last_commit_sha": "...",
  "pr_url": null,
  "pending_reason": null,
  "token_exhausted": { "llm": "claude|codex", "reset_at": "ISO timestamp or null" },
  "ts": "ISO timestamp"
}
```

## 부록 D. 의사결정 기록 (Grilling 19개 분기점)

| # | 분기점 | 결정 |
|---|--------|------|
| 1 | 워커 부트스트랩 방향 | Master push (SSH) |
| 2 | Lane 실행 단위 | Docker 컨테이너 |
| 3 | 컨테이너 라이프사이클 | Ephemeral per phase group |
| 4 | 인증 토폴로지 | NFS 인증 볼륨 + 마스터가 라우팅 결정자 |
| 5 | 프로젝트 볼륨/회복 | NFS 위 worktree, zero-loss recovery |
| 6 | Triage 트리거/실행 | Webhook + Codex 컨테이너, 마스터 라벨 부착 |
| 7 | 캐시 분할 | 3-tier (NFS bare repo + pnpm-store / NFS worktree / 워커 로컬 build) |
| 8 | Pending 감지/통지 | A+C (Stop hook + 출력 패턴) + Telegram |
| 9 | 헬스체크 프로토콜 | RabbitMQ 전용 상태 토픽 + 회복 트리거 매트릭스 |
| 10 | 워크트리 위치 | NFS (zero-loss recovery 핵심) |
| 11 | 설정파일/GitHub 권한 | YAML + GitHub PAT 분리 (Triage 격리) |
| 12 | 부트스트랩 명세 | Rust, Ubuntu+macOS, 마스터 registry, idempotent |
| 13 | GitHub 도달성 | Self-hosted runner (org-level), public repo 차단 |
| 14 | Phase 모델 | 3 phase group (Plan/Execute/Verify), 각 group 안에서 skill chain |
| 15 | 슈퍼바이저-에이전트 인터페이스 | 외부 데몬 슈퍼바이저 + tmux 호스팅 (사용자 attach UX) |
| 16 | 컨텍스트 핸드오프 | 영문 단계별 prompt + .overmind/ 디렉토리 규약 |
| 17 | 라운드 로빈 셀렉터 | Weighted-LRU + phase group diversity |
| 18 | 자원 격리 | cgroups + tmpfs + 디스크 quota + 호스트 포트 차단 |
| 19 | Triage 권한 | 스킬 자체 의사결정, 외부 정책 게이트 불필요 |
| R1 | Workflow YAML 인젝션 (post-review) | env 변수 + stdin 전달, `${{ toJSON(...) }}` 직접 보간 금지 |
| R2 | Triage 컨테이너 자격 격리 (post-review) | (1) `gh/` 미마운트 (2) GitHub 도메인 egress 차단 (3) prompt 명시 금지 — 3중 방어 |
| R3 | 계정 셀렉터 race (post-review) | `active_leases` 테이블 + SQLite WAL 트랜잭션으로 atomic lease 획득 |
| R4 | 컨테이너 PID 1 zombie reap (post-review) | `tini` 또는 `--init` 으로 init 의 reap 의무 수행, tmux 는 자식으로 |
| R5 | Bind mount 명세 명확화 (post-review) | overlayfs 아님 — Docker bind mount 의 inner-on-outer layering 으로 NFS worktree + worker-local node_modules 결합 |
| R6 | UID/GID 일관성 (post-review) | overmind 사용자 UID/GID = 1000 고정 (Linux), 컨테이너 `--user 1000:1000`, NFS export 소유자 1000:1000, 부트스트랩이 검증 |
| R7 | Claude Code tmux 호환성 (post-review) | agent image 가 tmux passthrough/extkeys 설정을 포함하고, attach UX 는 Shift+Enter fallback 및 Telegram/state.json authoritative 원칙을 명시 |
| R8 | Claude Agent View / agent teams 경계 (post-review) | Overmind 가 세션/lane/job 의 authoritative scheduler. Claude Agent View/background sessions/agent teams 는 기본 비활성화하고, UX 패턴만 dashboard/TUI 에 차용 |
| R9 | 컨테이너 오버헤드 최적화 방향 (post-review) | 컨테이너 통합 대신 image pre-pull, worker-local cache, worker affinity, pre-warmed container pool 로 spawn latency 를 줄임 |
| R10 | Repo-owned workflow contract (Symphony review) | 프로젝트별 prompt/runtime/hook/validation 정책은 `OVERMIND_WORKFLOW.md` 에 versioning 하고 strict template validation + last-known-good reload 를 적용 |
| R11 | Reconciliation-first scheduler (Symphony review) | 신규 dispatch 전에 running job 의 GitHub 상태와 claim 상태를 먼저 reconcile 하여 terminal/cancelled/ineligible 작업을 중지 |
| R12 | Single Workpad comment (Symphony review) | GitHub 이슈당 단일 `## Overmind Workpad` 댓글을 progress/handoff source of truth 로 사용하고 중복 진행 댓글을 만들지 않음 |

---

## 용어 어원 사전

- **SSH (Secure Shell)**: '안전한(Secure)' + '껍데기(Shell)'. 통신 내용을 암호화로 감싸는 기술
- **Docker**: '부두 노동자'. 호스트(배)에 컨테이너(짐)를 싣고 내리는 사람
- **PR (Pull Request)**: 내가 수정한 코드를 가져가 달라(Pull)고 요청(Request)
- **NFS (Network File System)**: 네트워크 너머 파일을 마치 로컬처럼 다루는 파일시스템
- **Tailscale**: 'Tail' + 'Scale'. 작은 무리(꼬리)부터 큰 규모(scale)까지 같은 방식으로 연결되는 메시 VPN
- **AFK (Away From Keyboard)**: 키보드 앞을 떠난 상태. 자율 운영의 약속어
- **Lane**: '차선'. 한 워커 안에서 동시 진행되는 작업 채널
- **Worktree**: git의 동일 저장소 다중 작업 디렉토리. 한 브랜치 = 한 worktree
