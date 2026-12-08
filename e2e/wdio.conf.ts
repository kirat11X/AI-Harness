import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import type { Options } from '@wdio/types';

function resolveBinaryPath(): string {
  if (process.env.AI_HARNESS_BINARY) {
    return process.env.AI_HARNESS_BINARY;
  }
  const repoRoot = path.resolve(import.meta.dirname, '..');
  const ext = process.platform === 'win32' ? '.exe' : '';
  const candidates = [
    path.join(repoRoot, 'target', 'debug', `ai-harness${ext}`),
    path.join(repoRoot, 'target', 'release', `ai-harness${ext}`),
    path.join(repoRoot, 'target', 'podman', 'debug', `ai-harness${ext}`),
  ];
  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) {
      return candidate;
    }
  }
  return candidates[0];
}

const isolatedHome =
  process.env.AI_HARNESS_HOME ||
  fs.mkdtempSync(path.join(os.tmpdir(), 'ai-harness-e2e-'));
const isolatedRepo = path.join(isolatedHome, 'workspace-repo');

process.env.AI_HARNESS_HOME = isolatedHome;
process.env.AI_HARNESS_TEST_MEMORY_SECRETS = '1';

export const config: Options.Testrunner = {
  runner: 'local',
  specs: ['./specs/**/*.ts'],
  maxInstances: 1,
  capabilities: [
    {
      'tauri:options': {
        application: resolveBinaryPath(),
      },
    } as Record<string, unknown>,
  ],
  services: [
    [
      'tauri',
      {
        autoInstallTauriDriver: true,
        tauriDriverParameters: process.env.TAURI_DRIVER_ARGS
          ? process.env.TAURI_DRIVER_ARGS.split(' ')
          : [],
      },
    ],
  ],
  framework: 'mocha',
  reporters: ['spec'],
  mochaOpts: {
    ui: 'bdd',
    timeout: 90_000,
  },
  onPrepare() {
    fs.mkdirSync(isolatedHome, { recursive: true });
    fs.mkdirSync(isolatedRepo, { recursive: true });
    if (!fs.existsSync(path.join(isolatedRepo, '.git'))) {
      execFileSync('git', ['init'], { cwd: isolatedRepo });
      execFileSync('git', ['config', 'user.name', 'E2E Runner'], {
        cwd: isolatedRepo,
      });
      execFileSync('git', ['config', 'user.email', 'e2e@harness.local'], {
        cwd: isolatedRepo,
      });
      fs.writeFileSync(path.join(isolatedRepo, 'README.md'), '# E2E Repo\n');
      execFileSync('git', ['add', '-A'], { cwd: isolatedRepo });
      execFileSync('git', ['commit', '-m', 'init'], { cwd: isolatedRepo });
    }
  },
  onComplete() {
    if (!process.env.AI_HARNESS_E2E_KEEP_TMP && isolatedHome.includes('ai-harness-e2e-')) {
      fs.rmSync(isolatedHome, { recursive: true, force: true });
    }
  },
};
