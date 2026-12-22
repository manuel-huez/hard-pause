import type { Block, Device, Pairing, Peer, SyncStatus } from '../../domain/model.ts';
import { Message, type Model } from '../model.ts';
import { isBusy } from '../status.ts';
import { button, type H, heading, icon, muted, panel, spinner, warningLine } from './common.ts';
import { sheet } from './plans.ts';

// Device sync: the cards in Settings, the pairing sheets, and the sync lines on
// Home and on waiting plans.

const DIRECT = 'Devices talk directly on your network. Nothing goes through a server.';

const platformName = (device: Device) => (device.platform === 'mac' ? 'Mac' : 'Windows');

const deviceIcon = (h: H, device: Device) =>
  icon(h, device.platform === 'mac' ? 'laptop' : 'desktop', 'muted');

const ago = (seconds: number) => {
  const units = [
    [86_400, 'day'],
    [3_600, 'hour'],
    [60, 'minute'],
  ] as const;
  for (const [length, name] of units) {
    const count = Math.floor(seconds / length);
    if (count > 0) return `${count} ${name}${count === 1 ? '' : 's'} ago`;
  }
  return 'just now';
};

const lastSynced = (model: Model, peer: Peer) =>
  peer.lastSyncedAt === undefined ? undefined : ago(model.now / 1000 - peer.lastSyncedAt);

const peerText = (model: Model, peer: Peer) => {
  switch (peer.state) {
    case 'synced':
      return `Synced ${lastSynced(model, peer) ?? 'just now'}`;
    case 'syncing':
      return 'Syncing…';
    case 'away': {
      const last = lastSynced(model, peer);
      return last === undefined
        ? 'Will sync when on the same network'
        : `Last seen ${last} · will sync when on the same network`;
    }
  }
};

const thisDevice = (h: H, sync: SyncStatus) =>
  panel(h).children(
    h.div
      .class('summary-line')
      .children(
        heading(h, 3, 'This device'),
        h.span
          .class('small strong muted')
          .children(sync.peers.length === 0 ? 'Not paired' : 'Syncing is on'),
      ),
    h.div
      .class('rule-row')
      .children(
        deviceIcon(h, sync.device),
        h.div
          .class('grow')
          .children(
            h.p.class('strong').children(sync.device.name),
            h.p.class('small muted').children(`${platformName(sync.device)} · this device`),
          ),
      ),
    sync.issue !== undefined && warningLine(h, sync.issue),
  );

const pairedDevices = (h: H, model: Model, sync: SyncStatus) =>
  panel(h).children(
    h.div.class('summary-line').children(
      heading(h, 3, 'Paired devices'),
      button(h, 'Add a device', Message.ClickedAddDevice(), {
        compact: true,
        primary: sync.peers.length === 0,
        disabled: isBusy(model),
      }),
    ),
    sync.peers.length === 0
      ? muted(
          h,
          'No paired devices yet. Pair another Mac or PC to keep the same plans, websites and schedules on both.',
        )
      : h.ul.class('rule-list').children(
          sync.peers.map((peer) =>
            h.li
              .key(peer.id)
              .class('rule-row')
              .children(
                deviceIcon(h, peer),
                h.div
                  .class('grow')
                  .children(
                    h.p.class('strong').children(peer.name),
                    h.p
                      .class('small', peer.state === 'synced' ? 'accent' : 'muted')
                      .children(`${platformName(peer)} · ${peerText(model, peer)}`),
                  ),
                button(h, 'Remove', Message.ClickedRemoveDevice({ id: peer.id }), {
                  compact: true,
                  disabled: isBusy(model),
                  label: `Remove ${peer.name}`,
                }),
              ),
          ),
        ),
    muted(
      h,
      sync.peers.length === 0
        ? 'Requests to end a plan sync too. Pairing never ends a plan early.'
        : 'Plans, websites, schedules and requests to end a plan stay the same on every paired device.',
    ),
    h.p.class('small muted').children(DIRECT),
  );

export const deviceCards = (h: H, model: Model) =>
  model.sync !== undefined && [thisDevice(h, model.sync), pairedDevices(h, model, model.sync)];

export const addDevice = (h: H, model: Model) =>
  sheet(h, 'add-device-title', 'alert', Message.ClosedDialog()).children(
    h.h2.id('add-device-title').class('display display-2').children('Add a device'),
    h.p('Open Hard Pause → Settings on the other device, then choose it here.'),
    spinner(h, 'Looking for devices on this network…'),
    h.ul.class('rule-list').children(
      (model.sync?.nearby ?? []).map((device) =>
        h.li
          .key(device.id)
          .class('rule-row')
          .children(
            deviceIcon(h, device),
            h.div
              .class('grow')
              .children(
                h.p.class('strong').children(device.name),
                h.p.class('small muted').children(platformName(device)),
              ),
            button(h, 'Pair', Message.ClickedPair({ id: device.id }), {
              compact: true,
              primary: true,
              disabled: isBusy(model),
              label: `Pair with ${device.name}`,
            }),
          ),
      ),
    ),
    h.div
      .class('hint')
      .children(
        h.p.class('small strong').children('Not showing up?'),
        h.ul
          .class('bullets small muted')
          .children(
            h.li('Open Hard Pause → Settings on the other device.'),
            h.li('Connect both devices to the same Wi-Fi or network.'),
            h.li('On Windows, set the network to Private.'),
          ),
      ),
    h.p.class('small muted').children(DIRECT),
    h.div.class('actions end').children(button(h, 'Close', Message.ClosedDialog())),
  );

/** The sheet for a pairing in progress. The other device can also start one. */
export const pairingSheet = (h: H, model: Model, pairing: Pairing) => {
  const { name } = pairing.device;
  const failed = pairing.stage === 'failed';
  return sheet(h, 'pairing-title', 'alert', Message.ClickedCancelPairing()).children(
    h.h2
      .id('pairing-title')
      .class('display display-2')
      .children(failed ? `Not paired with ${name}` : `Pair with ${name}?`),
    pairing.stage === 'connecting' && spinner(h, `Connecting to ${name}…`),
    failed && h.p.attr('role', 'alert').children(pairing.message ?? 'The pairing did not finish.'),
    pairing.code !== undefined &&
      !failed && [
        h.p(`Check that ${name} shows the same code.`),
        h.p
          .class('pairing-code')
          .attr('aria-label', `Pairing code ${[...pairing.code].join(' ')}`)
          .children(`${pairing.code.slice(0, 3)} ${pairing.code.slice(3)}`),
        muted(
          h,
          'After pairing, plans, websites, schedules and requests to end a plan stay the same on both devices.',
        ),
      ],
    pairing.stage === 'confirmed' && spinner(h, `Waiting for you to confirm on ${name}…`),
    h.div.class('actions end').children(
      button(h, failed ? 'Close' : 'Cancel', Message.ClickedCancelPairing(), {
        disabled: isBusy(model),
      }),
      pairing.stage === 'compare' &&
        button(h, 'Codes match', Message.ClickedCodesMatch(), {
          primary: true,
          disabled: isBusy(model),
        }),
    ),
  );
};

export const confirmRemoveDevice = (h: H, model: Model, id: string) => {
  const peer = model.sync?.peers.find((candidate) => candidate.id === id);
  return (
    peer !== undefined &&
    sheet(h, 'remove-device-title', 'alert', Message.ClosedDialog())
      .attr('role', 'alertdialog')
      .attr('aria-describedby', 'remove-device-body')
      .children(
        h.h2.id('remove-device-title').class('display display-2').children(`Remove ${peer.name}?`),
        h.p
          .id('remove-device-body')
          .children(
            'This stops syncing with it. It does not unlock anything, and active plans stay on.',
          ),
        h.div
          .class('actions end')
          .children(
            button(h, 'Cancel', Message.ClosedDialog()),
            button(h, 'Remove', Message.ConfirmedRemoveDevice({ id }), { primary: true }),
          ),
      )
  );
};

/** The devices that also count the wait of this plan. */
export const alsoWaiting = (h: H, model: Model, block: Block) => {
  const names = (model.sync?.peers ?? [])
    .filter((peer) => peer.waitingBlockIDs.includes(block.id))
    .map((peer) => peer.name);
  return (
    names.length > 0 &&
    h.p
      .class('sync-line muted small')
      .children(icon(h, 'link'), h.span(`Also waiting on ${names.join(', ')}`))
  );
};

export const waitAcrossDevices = (h: H, model: Model) =>
  (model.sync?.peers.length ?? 0) > 0 &&
  h.div
    .class('hint')
    .children(
      h.p.class('small strong').children('How the wait works across devices'),
      h.ul
        .class('bullets small muted')
        .children(
          h.li('A request to end a plan goes to every paired device.'),
          h.li('Each device checks the wait itself, with its own counter or signed internet time.'),
          h.li('A device that was away checks the wait again when it is back.'),
          h.li('So syncing never ends a plan early.'),
        ),
    );

export const syncLine = (h: H, model: Model) => {
  const peers = model.sync?.peers ?? [];
  const [only] = peers;
  if (only === undefined) return false;
  const synced = peers.filter((peer) => peer.state === 'synced').length;
  const text =
    peers.length > 1
      ? synced === peers.length
        ? `Synced with ${peers.length} devices`
        : `Synced with ${synced} of ${peers.length} devices`
      : only.state === 'synced'
        ? `Synced with ${only.name} · ${lastSynced(model, only) ?? 'just now'}`
        : only.state === 'syncing'
          ? `Syncing with ${only.name}…`
          : `${only.name} is away · will sync when on the same network`;
  return h.p
    .class('sync-line small', synced === peers.length ? 'accent' : 'muted')
    .children(icon(h, 'link'), h.span(text));
};
