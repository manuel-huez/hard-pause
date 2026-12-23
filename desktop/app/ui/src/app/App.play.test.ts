import { it } from '@effect/vitest';
import { Effect, Layer } from 'effect';
import { TestClock } from 'effect/testing';
import { HtmlLocator, HtmlPlay } from 'effect/ui/html/testing';
import { Locator, TestHost } from 'effect/ui/testing';
import { type Backend, BackendError, HardPauseBackend } from '../backend/Backend.ts';
import { makeMockBackend, MockBackend, type MockOptions } from '../backend/MockBackend.ts';
import { App } from './App.ts';

// Plays the app against the in-memory service. Time moves only with TestClock.

const AppTest = Layer.mergeAll(TestHost.layer(), MockBackend({ ready: true }));

const createAndStartFocusPlan = Effect.gen(function* () {
  const play = yield* HtmlPlay.make(App, {});
  yield* play.expect(Locator.text('No plans yet')).toExist();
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
  it.effect('unlock guidance follows the plan through its wait', () =>
    Effect.gen(function* () {
      const play = yield* createAndStartFocusPlan;
      yield* play.click('Home');
      yield* play.click(HtmlLocator.role('button', { name: 'Looking to unlock?' }));
      yield* play.expect(Locator.text('Give your choice a little time.')).toExist();
      yield* play.expect(Locator.text('Wait to end the plan: 15 minutes')).toExist();

      yield* play.click(
        HtmlLocator.role('button', {
          name: 'Request to end for plan Focus time',
        }),
      );
      yield* play
        .expect(
          Locator.text(
            'You already requested to end this plan. The time above shows the wait that is left.',
          ),
        )
        .toExist();
      yield* play.expect(Locator.text('Plan ends in 15m 00s')).toExist();

      yield* TestClock.adjust('60 seconds');
      yield* play.expect(Locator.text('Plan ends in 14m 00s')).toExist();

      yield* TestClock.adjust('15 minutes');
      yield* play.expect(Locator.text('This plan has ended.')).toExist();
      yield* play.expect(Locator.text('You can close this screen.')).toExist();

      yield* play.click(HtmlLocator.role('button', { name: 'Close unlock guidance' }));
      yield* play.expect(Locator.text('This plan has ended.')).toBeAbsent();
    }),
  );

  it.effect('pairs a device, shows its wait, and removes it', () =>
    Effect.gen(function* () {
      const play = yield* createAndStartFocusPlan;
      yield* play.click(HtmlLocator.role('button', { name: 'Settings' }));
      yield* play.click('Add a device');
      yield* play.click(HtmlLocator.role('button', { name: 'Pair with Studio MacBook' }));
      yield* play.expect(Locator.text('482 913')).toExist();
      yield* play.click('Codes match');
      yield* play.expect(Locator.text('Now confirm on Studio MacBook…')).toExist();
      yield* TestClock.adjust('2 seconds');
      yield* play.expect(HtmlLocator.role('button', { name: 'Remove Studio MacBook' })).toExist();

      yield* play.click(HtmlLocator.role('button', { name: 'Plans' }));
      yield* play.click(HtmlLocator.role('button', { name: 'Looking to unlock?' }));
      yield* play.click(
        HtmlLocator.role('button', {
          name: 'Request to end for plan Focus time',
        }),
      );
      yield* play.click(HtmlLocator.role('button', { name: 'Close unlock guidance' }));
      yield* play.expect(Locator.text('Also waiting on Studio MacBook')).toExist();

      yield* play.click(HtmlLocator.role('button', { name: 'Settings' }));
      yield* play.click(HtmlLocator.role('button', { name: 'Remove Studio MacBook' }));
      yield* play.click(HtmlLocator.role('button', { name: 'Remove' }));
      yield* play
        .expect(HtmlLocator.role('button', { name: 'Remove Studio MacBook' }))
        .toBeAbsent();
    }),
  );
});

const MacTest = Layer.mergeAll(TestHost.layer(), MockBackend({ ready: true, platform: 'mac' }));

it.layer(MacTest, { buildPerTest: true })('App on Mac', (it) => {
  it.effect('sets up Screen Time and asks for the current code', () =>
    Effect.gen(function* () {
      const play = yield* HtmlPlay.make(App, {});
      yield* play.expect(Locator.text('No plans yet')).toExist();
      yield* play.click('Settings');
      yield* play.click('Set up Screen Time');
      yield* play.click('Continue');
      yield* play.type(HtmlLocator.label('Current Screen Time code'), '1234');
      yield* play.click('Continue');
      yield* play
        .expect(Locator.text('The Screen Time code is set. Hard Pause keeps it.'))
        .toExist();
      yield* play.click('OK');
      yield* play.expect(Locator.text('On')).toExist();
      const lastCodeHelp =
        'If a device still asks for a code after removal, use the last removed code.';
      yield* play.expect(Locator.text(lastCodeHelp)).toBeAbsent();
      yield* play.click('Home');
      yield* play
        .expect(Locator.text('Screen Time is on. Hard Pause set the code and keeps it.'))
        .toExist();
      yield* play.click('Settings');
      yield* play.click('Replace the code');
      yield* play
        .expect(Locator.text('Screen Time has a new code. Hard Pause tested it and keeps it.'))
        .toExist();
      yield* play.click('OK');
      yield* play.click('Remove Screen Time protection');
      yield* play.expect(Locator.text('The Screen Time code was removed.')).toExist();
      yield* play.click('OK');
      yield* play.expect(Locator.text(lastCodeHelp)).toExist();
    }),
  );
});

const changed = (options: MockOptions, change: (backend: Backend) => Partial<Backend>) =>
  Layer.merge(
    TestHost.layer(),
    Layer.effect(
      HardPauseBackend,
      Effect.map(makeMockBackend(options), (backend) => ({
        ...backend,
        ...change(backend),
      })),
    ),
  );

const planButton = (name: string) => HtmlLocator.role('button', { name });
type AppPlay = Effect.Success<typeof createAndStartFocusPlan>;

const fillPlan = (play: AppPlay, goal: string) =>
  Effect.gen(function* () {
    yield* play.click(planButton('New plan'));
    yield* play.click(goal);
    yield* play.click('Continue');
    yield* play.type(HtmlLocator.label('Website'), 'example.com');
    yield* play.click('Continue');
  });

const turnOnPolicies = (play: AppPlay) =>
  Effect.gen(function* () {
    yield* play.click(planButton('Turn on'));
    yield* play.click('Replace and turn on');
  });

it.layer(AppTest, { buildPerTest: true })('Plan rules', (it) => {
  it.effect('a break can be cancelled, and the plan can only be ended during a break', () =>
    Effect.gen(function* () {
      const play = yield* createAndStartFocusPlan;
      yield* play.click(planButton('Request a break from plan Focus time'));
      yield* play.click(planButton('Request a break'));
      yield* play.expect(Locator.text('Break in 5m 00s')).toExist();
      yield* play.click(planButton('Cancel break request for plan Focus time'));
      yield* play.expect(Locator.text('Active')).toExist();

      yield* play.click(planButton('Request a break from plan Focus time'));
      yield* play.click(planButton('Request a break'));
      yield* TestClock.adjust('4 minutes');
      yield* play.expect(planButton('Request to end for plan Focus time')).toBeAbsent();
      yield* TestClock.adjust('1 minute');
      yield* play.expect(Locator.text('On a break · 5m 00s left')).toExist();
      yield* play.click(planButton('Request to end for plan Focus time'));
      yield* play.expect(Locator.text('On a break · plan ends in 15m 00s')).toExist();
    }),
  );

  it.effect('a plan starts, and can then only get more rules', () =>
    Effect.gen(function* () {
      const play = yield* createAndStartFocusPlan;
      yield* play.expect(Locator.text('Active')).toExist();
      yield* play.expect(Locator.text('Ends by itself in 1h 00m')).toExist();
      yield* play.expect(planButton('Edit plan Focus time')).toBeAbsent();
      yield* play.expect(planButton('Delete plan Focus time')).toBeAbsent();
      yield* play.click(planButton('Add rules to plan Focus time'));
      yield* play.expect(planButton('Remove example.com')).toBeAbsent();
      yield* play.type(HtmlLocator.label('Website to add'), 'news.com');
      yield* play.click(planButton('Add rules'));
      yield* play.expect(Locator.text('Rules and waits · Pause · 2 websites')).toExist();
      yield* play.expect(Locator.text('Active')).toExist();
    }),
  );

  it.effect('a draft is not lost by accident; a saved plan can be edited and deleted', () =>
    Effect.gen(function* () {
      const play = yield* HtmlPlay.make(App, {});
      yield* fillPlan(play, 'Spend less time');
      yield* play.click('Cancel');
      yield* play.click('Keep editing');
      yield* play.click('Save for later');
      yield* play.expect(Locator.text('Not active')).toExist();
      yield* play.click(planButton('Edit plan Less time'));
      yield* play.type(HtmlLocator.label('Plan name'), 'Evenings');
      yield* play.click('Continue');
      yield* play.click('Cancel');
      yield* play.click(planButton('Discard'));
      yield* play.click(planButton('Edit plan Less time'));
      yield* play.type(HtmlLocator.label('Plan name'), 'Evenings');
      yield* play.click('Continue');
      yield* play.click('Save changes');
      yield* play.click(planButton('Delete plan Evenings'));
      yield* play.click(planButton('Delete'));
      yield* play.expect(Locator.text('No plans yet')).toExist();
    }),
  );

  it.effect('blocks websites, pages and patterns, and refuses anything else', () =>
    Effect.gen(function* () {
      const play = yield* HtmlPlay.make(App, {});
      yield* play.click(planButton('New plan'));
      yield* play.click('Spend less time');
      yield* play.click('Continue');
      const website = HtmlLocator.label('Website');
      const add = (text: string) =>
        Effect.andThen(play.type(website, text), play.keydown(website, 'Enter'));
      yield* add(' HTTPS://YouTube.com/ ');
      yield* add('Reddit.com/r/focus/');
      yield* add('*.news.com');
      for (const refused of ['not a site', 'ftp://example.com', 'user@example.com']) {
        yield* add(refused);
        yield* play
          .expect(
            Locator.text(
              'Enter a website or pattern such as example.com, example.com/page, or *.example.com.',
            ),
          )
          .toExist();
      }
      yield* play.type(website, '');
      yield* play.expect(planButton('Remove youtube.com')).toExist();
      yield* play.expect(planButton('Remove reddit.com/r/focus')).toExist();
      yield* play.expect(planButton('Remove *.news.com')).toExist();
      yield* play.click(HtmlLocator.role('switch', { name: 'Include subdomains for youtube.com' }));
      yield* play.click(planButton('Remove *.news.com'));
      yield* play.click('Continue');
      yield* play.click('Save for later');
      yield* play.expect(Locator.text('Rules and waits · Pause · 2 websites')).toExist();
    }),
  );

  it.effect('a Hard Pause plan needs browser policies, and has no breaks', () =>
    Effect.gen(function* () {
      const play = yield* HtmlPlay.make(App, {});
      yield* fillPlan(play, 'Stay away');
      yield* play.click('Hard Pause');
      yield* play.click(HtmlLocator.role('button', { name: /^Start plan/ }));
      yield* play.expect(Locator.text('Turn on browser policies?')).toExist();
      yield* turnOnPolicies(play);
      yield* play.click(HtmlLocator.role('button', { name: /^Start plan/ }));
      yield* play.expect(Locator.text('Active')).toExist();
      yield* play.expect(planButton('Request a break from plan Stay away')).toBeAbsent();

      // The policies stay on while the plan needs them.
      yield* play.click(planButton('Settings'));
      yield* play.expect(planButton('Remove browser policies')).toBeAbsent();
      yield* play.click(planButton('Plans'));
      yield* play.click(planButton('Request to end for plan Stay away'));
      yield* play.expect(Locator.text('Plan ends in 7d 0h')).toExist();
    }),
  );

  it.effect('a Hard Pause plan does not start while the browser policies are ending', () =>
    Effect.gen(function* () {
      const play = yield* HtmlPlay.make(App, {});
      yield* fillPlan(play, 'Stay away');
      yield* play.click('Hard Pause');
      yield* play.click('Save for later');
      yield* play.click(planButton('Settings'));
      yield* play.click(planButton('Turn on browser policies'));
      yield* turnOnPolicies(play);
      yield* play.click(planButton('Remove browser policies'));
      yield* play.expect(Locator.text('Ready to remove')).toExist();
      yield* play.click(planButton('Plans'));
      yield* play.click(planButton('Start plan Stay away'));
      yield* play.expect(Locator.text('You cannot start this plan yet')).toExist();
    }),
  );
});

it.layer(Layer.mergeAll(TestHost.layer(), MockBackend()), {
  buildPerTest: true,
})('Setup', (it) => {
  it.effect('goes from the first start to the first plan', () =>
    Effect.gen(function* () {
      const play = yield* HtmlPlay.make(App, {});
      yield* play.click(planButton('Install protection'));
      yield* play.click(planButton('Turn on'));
      yield* play.expect(Locator.text('No plans yet')).toExist();
    }),
  );
});

it.layer(Layer.mergeAll(TestHost.layer(), MockBackend({ ready: true, updateAvailable: true })), {
  buildPerTest: true,
})('Update', (it) => {
  it.effect('a failed update does not lock the plans', () =>
    Effect.gen(function* () {
      const play = yield* createAndStartFocusPlan;
      yield* play.click(planButton('Settings'));
      yield* play.click('Check for updates');
      yield* play.expect(Locator.text('The update did not finish')).toExist();
      yield* play.click(planButton('Home'));
      yield* play.click(planButton('Request a break from plan Focus time'));
      yield* play.click(planButton('Request a break'));
      yield* play.expect(Locator.text('Break in 5m 00s')).toExist();
      yield* play.click('Not now');
      yield* play.expect(Locator.text('The update did not finish')).toBeAbsent();
    }),
  );
});

let serviceDown = false;
const Unreliable = changed({ ready: true }, (backend) => ({
  serviceCall: (op, payload) =>
    Effect.suspend(() =>
      serviceDown
        ? Effect.fail(
            new BackendError({
              code: 'service_unavailable',
              message: 'No answer.',
            }),
          )
        : backend.serviceCall(op, payload),
    ),
}));

it.layer(Unreliable, { buildPerTest: true })('Protection that stops answering', (it) => {
  it.effect('keeps showing the plans, never as ended, and recovers', () =>
    Effect.gen(function* () {
      yield* Effect.addFinalizer(() => Effect.sync(() => (serviceDown = false)));
      const play = yield* createAndStartFocusPlan;
      yield* play.click(planButton('Home'));
      serviceDown = true;
      yield* TestClock.adjust('2 seconds');
      yield* play.expect(Locator.text('Cannot reach protection. Trying again…')).toExist();
      yield* play.expect(Locator.text('Active')).toExist();
      yield* play.expect(planButton('Request a break from plan Focus time')).toBeDisabled();
      serviceDown = false;
      yield* TestClock.adjust('2 seconds');
      yield* play.expect(planButton('Request a break from plan Focus time')).toBeDisabled(false);
    }),
  );
});

it.layer(AppTest, { buildPerTest: true })('Paired devices', (it) => {
  it.effect('a confirmation closes when another device deletes its plan', () =>
    Effect.gen(function* () {
      const play = yield* HtmlPlay.make(App, {});
      const backend = yield* HardPauseBackend;
      yield* fillPlan(play, 'Spend less time');
      yield* play.click('Save for later');
      yield* play.click(planButton('Start plan Less time'));
      // An open dialog blocks the shortcut for a new plan.
      yield* Effect.exit(play.press('n', { ctrl: true }));
      yield* play.expect(Locator.text('What do you want to do?')).toBeAbsent();
      yield* backend.serviceCall('delete', {
        id: '00000000-0000-4000-8000-000000000001',
        expectedRevision: 1,
      });
      yield* TestClock.adjust('2 seconds');
      yield* play.expect(planButton('Start plan')).toBeAbsent();
      yield* play.press('n', { ctrl: true });
      yield* play.expect(Locator.text('What do you want to do?')).toExist();
    }),
  );
});

const UnreadableScreenTime = changed({ ready: true, platform: 'mac' }, () => ({
  screenTimeStatus: Effect.fail(
    new BackendError({
      code: 'state_unavailable',
      message: 'Hard Pause cannot read its Screen Time state.',
    }),
  ),
}));

it.layer(UnreadableScreenTime, { buildPerTest: true })('Screen Time that cannot be read', (it) => {
  it.effect('says why on Home, and offers no new setup', () =>
    Effect.gen(function* () {
      const play = yield* HtmlPlay.make(App, {});
      yield* play.expect(Locator.text('Hard Pause cannot check Screen Time')).toExist();
      yield* play.expect(Locator.text('Hard Pause cannot read its Screen Time state.')).toExist();
      yield* play.expect(planButton('Check now')).toExist();
      yield* play.click(planButton('Settings'));
      yield* play.expect(planButton('Set up Screen Time')).toBeAbsent();
    }),
  );
});

const ScreenTimeRemoved = changed({ ready: true, platform: 'mac' }, (backend) => ({
  screenTimeStatus: Effect.map(backend.screenTimeStatus, (status) => ({
    ...(status as object),
    phase: 'active',
    needed: 'repair',
  })),
}));

it.layer(ScreenTimeRemoved, { buildPerTest: true })('Screen Time that was removed', (it) => {
  it.effect('keeps saying so on Home after "Not now"', () =>
    Effect.gen(function* () {
      const play = yield* HtmlPlay.make(App, {});
      yield* play.click('Not now');
      yield* play.expect(Locator.text('Screen Time protection is off')).toExist();
      yield* play.expect(planButton('Restore Screen Time')).toExist();
    }),
  );
});

const NoAccess = changed({ ready: true, platform: 'mac' }, (backend) => ({
  agentStatus: Effect.map(backend.agentStatus, (status) => ({
    ...(status as object),
    access: false,
  })),
}));

it.layer(NoAccess, { buildPerTest: true })('Mac without Accessibility', (it) => {
  it.effect('says so, and starts no plan', () =>
    Effect.gen(function* () {
      const play = yield* HtmlPlay.make(App, {});
      yield* play.expect(Locator.text('Hard Pause cannot check your browsers')).toExist();
      yield* play.click(planButton('Plans'));
      yield* play.expect(planButton('New plan')).toBeDisabled();
    }),
  );
});
