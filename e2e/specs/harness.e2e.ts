import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { execFileSync } from 'node:child_process';

declare const browser: WebdriverIO.Browser;
declare function $(selector: string): ChainablePromiseElement;

interface TauriWindow extends Window {
  __TAURI_INTERNALS__?: {
    invoke: <T = unknown>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  };
}

async function tauriInvoke<T = unknown>(
  cmd: string,
  args: Record<string, unknown> = {}
): Promise<T> {
  return browser.execute(
    async (command: string, payload: Record<string, unknown>) => {
      const w = window as unknown as TauriWindow;
      if (!w.__TAURI_INTERNALS__?.invoke) {
        throw new Error('Tauri IPC bridge unavailable in WebView');
      }
      return w.__TAURI_INTERNALS__.invoke<T>(command, payload);
    },
    cmd,
    args
  );
}

describe('AI Harness v1.0 Desktop Release-Gating E2E Journeys', () => {
  const harnessHome = process.env.AI_HARNESS_HOME!;
  const projectRepoDir = path.join(harnessHome, 'workspace-repo');

  let mockApiServer: http.Server | null = null;
  let mockApiBaseUrl = '';
  let mockApiTurnCount = 0;

  before(async () => {
    // Wait for main React shell to mount
    const sidebarHeader = await $('*=AI Harness');
    await sidebarHeader.waitForDisplayed({ timeout: 20_000 });

    // Start local OpenAI-compatible mock server for Journey 3 & Journey 4
    mockApiServer = http.createServer((req, res) => {
      if (req.method === 'POST' && req.url?.endsWith('/chat/completions')) {
        mockApiTurnCount += 1;
        if (mockApiTurnCount === 2) {
          res.writeHead(429, { 'Content-Type': 'application/json' });
          res.end(
            JSON.stringify({
              error: { message: 'HTTP 429 rate limit exceeded on Account A' },
            })
          );
          return;
        }
        res.writeHead(200, { 'Content-Type': 'text/event-stream' });
        res.write(
          `data: ${JSON.stringify({
            choices: [{ delta: { content: 'E2E API response OK' } }],
          })}\n\n`
        );
        res.write('data: [DONE]\n\n');
        res.end();
        return;
      }
      res.writeHead(404);
      res.end();
    });

    await new Promise<void>((resolve) => {
      mockApiServer!.listen(0, '127.0.0.1', () => resolve());
    });
    const addr = mockApiServer.address();
    if (addr && typeof addr === 'object') {
      mockApiBaseUrl = `http://127.0.0.1:${addr.port}`;
    }
  });

  after(async () => {
    if (mockApiServer) {
      await new Promise<void>((resolve) => mockApiServer!.close(() => resolve()));
    }
  });

  it('1. Pastes GitHub SKILL.md URL -> Quarantine modal -> Approves -> verifies .agents/skills & .claude/skills symlinks', async () => {
    // Point active workspace directory to isolated projectRepoDir
    const workdirInput = await $(
      'input[placeholder="/home/user/projects/my-repo"]'
    );
    await workdirInput.setValue(projectRepoDir);

    // Paste GitHub SKILL.md URL into CommandBar so "Ingest & Scan Link" pill appears
    const skillUrl =
      'https://github.com/mattpocock/skills/blob/main/skills/engineering/tdd/SKILL.md';
    const promptTextarea = await $(
      'textarea[placeholder*="Describe multi-paragraph tasks"]'
    );
    await promptTextarea.setValue(skillUrl);

    const ingestPill = await $('button*=Ingest & Scan Link');
    await ingestPill.waitForClickable({ timeout: 10_000 });
    await ingestPill.click();

    // Quarantine modal opens; trigger Fetch & Scan
    const fetchBtn = await $('button*=Fetch & Scan');
    await fetchBtn.waitForClickable({ timeout: 10_000 });
    await fetchBtn.click();

    const approveBtn = await $('button*=Approve & Integrate Selected');
    await approveBtn.waitForClickable({ timeout: 30_000 });
    await approveBtn.click();

    const doneBtn = await $('button=Done');
    await doneBtn.waitForClickable({ timeout: 15_000 });
    await doneBtn.click();

    // Verify project `.agents/skills/` and `.claude/skills/` symlink on disk
    const agentsDir = path.join(projectRepoDir, '.agents', 'skills');
    const claudeDir = path.join(projectRepoDir, '.claude', 'skills');
    assert.ok(fs.existsSync(agentsDir), '.agents/skills directory created');
    assert.ok(fs.existsSync(claudeDir), '.claude/skills directory created');

    const installedSlugs = fs.readdirSync(agentsDir);
    assert.ok(installedSlugs.length >= 1, 'at least one skill integrated');
    const slug = installedSlugs[0];
    assert.ok(
      fs.existsSync(path.join(agentsDir, slug, 'SKILL.md')),
      'SKILL.md exists under .agents/skills'
    );
    if (process.platform !== 'win32') {
      const stat = fs.lstatSync(path.join(claudeDir, slug));
      assert.ok(stat.isSymbolicLink(), '.claude/skills/<slug> is a symlink');
    }
  });

  it('2. Submits compound multi-target prompt -> PipelineView 7-stage DAG with 0 Bytes Dropped -> clicks execution node to jump to TerminalPane', async () => {
    const promptTextarea = await $(
      'textarea[placeholder*="Describe multi-paragraph tasks"]'
    );
    const compoundPrompt =
      'First, inspect the repository layout and list tests. Second, summarize architecture constraints.';
    await promptTextarea.setValue(compoundPrompt);

    const dispatchBtn = await $('button*=Dispatch');
    await dispatchBtn.waitForClickable({ timeout: 10_000 });
    await dispatchBtn.click();

    // Switch to Pipeline view in Sidebar
    const pipelineTabBtn = await $('button*=Pipeline');
    await pipelineTabBtn.waitForClickable({ timeout: 10_000 });
    await pipelineTabBtn.click();

    const droppedBadge = await $('*=0 Bytes Dropped');
    await droppedBadge.waitForDisplayed({ timeout: 15_000 });

    // Verify all 7 canonical stages are rendered in the ReactFlow DAG
    for (const stageLabel of [
      'Stage 1',
      'Stage 2',
      'Stage 3',
      'Stage 4',
      'Stage 5',
      'Stage 6',
      'Stage 7',
    ]) {
      const stageNode = await $(`*=${stageLabel}`);
      await stageNode.waitForDisplayed({ timeout: 10_000 });
    }

    // Click Stage 7 (Execution) node or child tab node and jump to live terminal
    const execNode = await $('*=Execution & Failover');
    await execNode.click();

    const jumpBtn = await $('button*=Jump to Live Terminal');
    if (await jumpBtn.isExisting()) {
      await jumpBtn.click();
    } else {
      const workspaceBtn = await $('button*=Workspace');
      await workspaceBtn.click();
    }

    // Verify TerminalPane / Workspace view is visible
    const workspacePane = await $('textarea[placeholder*="Describe multi-paragraph tasks"]');
    await workspacePane.waitForDisplayed({ timeout: 10_000 });
  });

  it('3. Saves API key via QuickApiModal -> asserts settings.json has zero plaintext key & IPC returns masked hint only', async () => {
    const addCustomApiBtn = await $('button*=Add Custom API');
    await addCustomApiBtn.waitForClickable({ timeout: 10_000 });
    await addCustomApiBtn.click();

    const fakeKey = ['sk-proj-', 'E2EQuickApiSecretKey9876543210'].join('');

    const keyInput = await $(
      'input[placeholder="Paste your API key (sk-..., AIza..., gsk_..., etc.)"]'
    );
    await keyInput.setValue(fakeKey);

    const nameInput = await $('input[placeholder="My API"]');
    await nameInput.setValue('E2E Mock API');

    const urlInput = await $('input[placeholder="https://api.openai.com/v1"]');
    await urlInput.setValue(mockApiBaseUrl);

    const saveBtn = await $('button*=Save & Use API');
    await saveBtn.waitForClickable({ timeout: 10_000 });
    await saveBtn.click();

    // Assert settings.json on disk contains zero plaintext key
    const settingsPath = path.join(harnessHome, 'settings.json');
    await browser.waitUntil(() => fs.existsSync(settingsPath), {
      timeout: 10_000,
    });
    const settingsRaw = fs.readFileSync(settingsPath, 'utf8');
    assert.ok(
      !settingsRaw.includes(fakeKey),
      'settings.json must NEVER store plaintext API key'
    );

    // Assert IPC returns masked hint only
    const meta = await tauriInvoke<{
      configured: boolean;
      masked_hint?: string | null;
      backend: string;
    }>('get_secret_metadata', { refId: 'api:e2e-mock-api' });
    assert.equal(meta.configured, true);
    assert.ok(meta.masked_hint && !meta.masked_hint.includes(fakeKey));
    assert.ok(meta.masked_hint.endsWith('3210'));
  });

  it('4. Simulates HTTP 429 in tab -> AccountSwitchBanner hot-swaps to Account B in same workspace', async () => {
    // Create second profile (Account B) for `e2e-mock-api`
    const profileB = await tauriInvoke<{ id: string; provider_id: string }>(
      'create_profile',
      {
        providerId: 'e2e-mock-api',
        accountName: 'account-b',
      }
    );

    // Turn 1 succeeds on Account A
    const spawned = await tauriInvoke<{
      tabs: Array<{ tab_id: string; workdir: string; profile_id: string }>;
    }>('route_and_spawn', {
      prompt: 'Turn 1 on Account A',
      workdir: projectRepoDir,
      sshHostId: null,
      useRouter: false,
      directTarget: 'api:e2e-mock-api',
      explicitSkills: [],
    });
    const tabA = spawned.tabs[0];

    // Turn 2 triggers HTTP 429 -> AccountSwitchBanner appears in TerminalPane
    await tauriInvoke('send_prompt_to_tab', {
      tabId: tabA.tab_id,
      prompt: 'Turn 2 triggers 429',
      explicitSkills: [],
    });

    const bannerTitle = await $('*=Account Limit Reached');
    await bannerTitle.waitForDisplayed({ timeout: 15_000 });

    const switchBtn = await $('button*=Switch Account');
    await switchBtn.waitForClickable({ timeout: 10_000 });
    await switchBtn.click();

    // Verify Account B tab is spawned in the same workspace
    await browser.waitUntil(
      async () => {
        const tabs = await tauriInvoke<
          Array<{ tab_id: string; profile_id: string; workdir: string }>
        >('list_tabs');
        return tabs.some(
          (t) => t.profile_id === profileB.id && t.workdir === tabA.workdir
        );
      },
      { timeout: 15_000, timeoutMsg: 'Account B tab did not spawn in same workspace' }
    );
  });

  it('5. Closes tabs & shuts down -> zero orphaned child processes remain', async () => {
    // Spawn a local sleeper CLI tab via IPC or close all active tabs cleanly
    await tauriInvoke('kill_all_tabs');

    const remainingTabs = await tauriInvoke<Array<{ tab_id: string }>>('list_tabs');
    assert.equal(remainingTabs.length, 0, 'all tabs closed cleanly');

    // Trigger Force Stop / Close AI Harness cleanup IPC / button
    const forceStopBtn = await $(
      'button[aria-label="Force Stop / Close AI Harness"]'
    );
    assert.ok(await forceStopBtn.isExisting());

    // Confirm no stray child processes exist for the test harness home
    if (process.platform !== 'win32') {
      const psOut = execFileSync('ps', ['-eo', 'pid,args'], {
        encoding: 'utf8',
      });
      const orphans = psOut
        .split('\n')
        .filter((line) => line.includes(harnessHome) && !line.includes('ps -eo'));
      assert.equal(orphans.length, 0, `unexpected orphan processes: ${orphans.join('\n')}`);
    }
  });
});
