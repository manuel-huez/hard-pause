import { it } from '@effect/vitest';
import { Effect, Layer } from 'effect';
import { TestClock } from 'effect/testing';
import { HtmlLocator, HtmlPlay } from 'effect/ui/html/testing';
import { Locator, TestHost } from 'effect/ui/testing';
import { MockBackend } from '../backend/MockBackend.ts';
import { App } from './App.ts';

// Plays the app against the in-memory service. Time moves only with TestClock.

const AppTest = Layer.mergeAll(TestHost.layer(), MockBackend({ ready: true }));

const createAndStartFocusPlan = Effect.gen(function* () {
  const play = yield* HtmlPlay.make(App, {});
  yield* play.expect(Locator.text('Protection is ready.')).toExist();
  yield* play.click('Go to Plans');
  yield* play.click('New plan');
  yield* play.click('Focus for a while');
  yield* play.click('Continue');
  yield* play.type(HtmlLocator.label('Website'), 'example.com');
  yield* play.keydown(HtmlLocator.label('Website'), 'Enter');
  yield* play.click('Continue');
  yield* play.click(HtmlLocator.role('button', { name: /^Start plan/ }));
  return play;
});

it.layer(AppTest, { buildPerTest: true })('App', (it) => {
  it.effect('creates and starts a plan', () =>
    Effect.gen(function* () {
      const play = yield* createAndStartFocusPlan;
      yield* play.expect(Locator.text('Focus time')).toExist();
      yield* play.expect(Locator.text('Active')).toExist();
      yield* play.expect(Locator.text('Fixed end in 1h 00m')).toExist();
    }),
  );

  it.effect('unlock guidance follows the plan through its wait', () =>
    Effect.gen(function* () {
      const play = yield* createAndStartFocusPlan;
      yield* play.click('Home');
      yield* play.click(HtmlLocator.role('button', { name: 'Looking to unlock sooner?' }));
      yield* play.expect(Locator.text('Give your choice a little time.')).toExist();
      yield* play.expect(Locator.text('You can request to end this plan below.')).toExist();
      yield* play.expect(Locator.text('Wait to end: 15 minutes')).toExist();

      yield* play.click(HtmlLocator.role('button', { name: 'Request to end for plan Focus time' }));
      yield* play
        .expect(
          Locator.text(
            'A request to end this plan is already waiting. The countdown above shows the remaining wait.',
          ),
        )
        .toExist();
      yield* play.expect(Locator.text('Plan ends in 15m 00s')).toExist();

      yield* TestClock.adjust('60 seconds');
      yield* play.expect(Locator.text('Plan ends in 14m 00s')).toExist();

      yield* TestClock.adjust('15 minutes');
      yield* play.expect(Locator.text('This pause has ended.')).toExist();
      yield* play.expect(Locator.text('You can close this screen.')).toExist();

      yield* play.click(HtmlLocator.role('button', { name: 'Close unlock guidance' }));
      yield* play.expect(Locator.text('This pause has ended.')).toBeAbsent();
    }),
  );

  it.effect('pairs a device, shows its wait, and removes it', () =>
    Effect.gen(function* () {
      const play = yield* createAndStartFocusPlan;
      yield* play.click(HtmlLocator.role('button', { name: 'Settings' }));
      yield* play.expect(Locator.text('Not paired')).toExist();
      yield* play.click('Add a device');
      yield* play.click(HtmlLocator.role('button', { name: 'Pair with Studio MacBook' }));
      yield* play.expect(Locator.text('482 913')).toExist();
      yield* play.click('Codes match');
      yield* play.expect(Locator.text('Waiting for you to confirm on Studio MacBook…')).toExist();
      yield* TestClock.adjust('2 seconds');
      yield* play.expect(Locator.text('Syncing is on')).toExist();

      yield* play.click(HtmlLocator.role('button', { name: 'Plans' }));
      yield* play.click(HtmlLocator.role('button', { name: 'Looking to unlock sooner?' }));
      yield* play.click(HtmlLocator.role('button', { name: 'Request to end for plan Focus time' }));
      yield* play.click(HtmlLocator.role('button', { name: 'Close unlock guidance' }));
      yield* play.expect(Locator.text('Also waiting on Studio MacBook')).toExist();

      yield* play.click(HtmlLocator.role('button', { name: 'Settings' }));
      yield* play.click(HtmlLocator.role('button', { name: 'Remove Studio MacBook' }));
      yield* play.click(HtmlLocator.role('button', { name: 'Remove' }));
      yield* play.expect(Locator.text('Not paired')).toExist();
    }),
  );
});

it.layer(Layer.mergeAll(TestHost.layer(), MockBackend({ ready: true, serviceInstalled: false })), {
  buildPerTest: true,
})('App after a reinstall', (it) => {
  it.effect('offers setup again when the service is missing', () =>
    Effect.gen(function* () {
      const play = yield* HtmlPlay.make(App, {});
      yield* play.click(HtmlLocator.role('button', { name: 'Install protection' }));
      yield* play.expect(Locator.text('Protection is ready.')).toExist();
    }),
  );
});

const MacTest = Layer.mergeAll(TestHost.layer(), MockBackend({ ready: true, platform: 'mac' }));

it.layer(MacTest, { buildPerTest: true })('App on Mac', (it) => {
  it.effect('sets up Screen Time and asks for the current code', () =>
    Effect.gen(function* () {
      const play = yield* HtmlPlay.make(App, {});
      yield* play.expect(Locator.text('Protection is ready.')).toExist();
      yield* play.click('Settings');
      yield* play.click('Set up Screen Time');
      yield* play.click('Continue');
      yield* play.type(HtmlLocator.label('Current Screen Time code'), '1234');
      yield* play.click('Continue');
      yield* play.expect(Locator.text('The private Screen Time code is set.')).toExist();
      yield* play.click('OK');
      yield* play.expect(Locator.text('On')).toExist();
      yield* play.click('Remove Screen Time protection');
      yield* play.expect(Locator.text('The Screen Time code was removed.')).toExist();
    }),
  );
});
