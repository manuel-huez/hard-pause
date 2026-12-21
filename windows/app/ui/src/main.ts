import { Effect, Layer } from 'effect';
import { BrowserHost } from 'effect/ui/html';
import { App } from './app/App.ts';
import { MockBackend } from './backend/MockBackend.ts';
import { isTauri, TauriBackend } from './backend/TauriBackend.ts';
import './styles.css';

// Inside Tauri the host answers. In a normal browser (`npm run dev`) the
// in-memory mock does, with waits 60 times faster; add `?ready` to skip setup.
const backend = isTauri()
  ? TauriBackend
  : MockBackend({
      ready: new URLSearchParams(location.search).has('ready'),
      timeScale: 60,
      latencyMs: 300,
    });

const Main = BrowserHost.mount(App, {}, document.getElementById('root')!).pipe(
  Layer.provide(backend),
);

Layer.launch(Main).pipe(Effect.runFork);
