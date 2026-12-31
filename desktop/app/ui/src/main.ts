import { isTauri } from '@tauri-apps/api/core';
import { Effect, Layer } from 'effect';
import { BrowserHost } from 'effect/ui/html';
import { App } from './app/App.ts';
import { AccessReminder, Notice, ScreenTimeReminder, ScreenTimeUnchecked } from './app/Notice.ts';
import { MockBackend } from './backend/MockBackend.ts';
import { TauriBackend } from './backend/TauriBackend.ts';
import './styles.css';

// Inside Tauri the host answers. In a normal browser (`npm run dev`) the
// in-memory mock does, with waits 60 times faster; add `?ready` to skip setup and `?mac` for the Mac screens.
const backend = isTauri()
  ? TauriBackend
  : MockBackend({
      ready: new URLSearchParams(location.search).has('ready'),
      platform: new URLSearchParams(location.search).has('mac') ? 'mac' : 'windows',
      timeScale: 60,
      latencyMs: 300,
    });

const root = document.getElementById('root')!;
const query = new URLSearchParams(location.search);
const browser = query.get('notice');
const reminder = query.get('reminder');
const reminders: Record<string, typeof AccessReminder> = {
  access: AccessReminder,
  'screen-time': ScreenTimeReminder,
  'screen-time-unchecked': ScreenTimeUnchecked,
};
const Main =
  reminder !== null
    ? BrowserHost.mount(reminders[reminder]!, {}, root)
    : browser === null
      ? BrowserHost.mount(App, {}, root).pipe(Layer.provide(backend))
      : BrowserHost.mount(Notice(browser, query.get('lockout') ?? ''), {}, root);

Layer.launch(Main).pipe(Effect.runFork);
