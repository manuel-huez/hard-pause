import type { Block, Device, Pairing, Peer } from '../../domain/model.ts';
import { Message, type Model } from '../model.ts';
import { isBusy } from '../status.ts';
import {
  button,
  type H,
  heading,
  icon,
  muted,
  panel,
  sheet,
  spinner,
  warningLine,
} from './common.ts';

// Device sync: the card in Settings, the pairing sheets, and the sync lines on
// Home and on waiting plans.

const PLATFORMS = { mac: 'Mac', windows: 'Windows', linux: 'Linux' };
const platformName = (device: Device) => PLATFORMS[device.platform];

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
        ? 'Syncs when it is on this network'
        : `Last seen ${last} · syncs when it is on this network`;
    }
  }
};

const deviceText = (h: H, device: Device, detail: string, synced = false) =>
  h.div
    .class('grow')
    .children(
      h.p.class('strong').children(device.name),
      h.p
        .class('small', synced ? 'accent' : 'muted')
        .children(`${platformName(device)} · version ${device.version ?? 'unknown'} · ${detail}`),
    );

export const devicesCard = (h: H, model: Model) => {
  const sync = model.sync;
  if (sync === undefined) return false;
  return panel(h).children(
    h.div.class('summary-line').children(
      heading(h, 3, 'Devices'),
      button(h, 'Add a device', Message.ClickedAddDevice(), {
        compact: true,
        disabled: isBusy(model),
      }),
    ),
    h.ul.class('rule-list').children(
      h.li
        .key(sync.device.id)
        .class('rule-row')
        .children(deviceIcon(h, sync.device), deviceText(h, sync.device, 'this device')),
      sync.peers.map((peer) =>
        h.li
          .key(peer.id)
          .class('rule-row')
          .children(
            deviceIcon(h, peer),
            deviceText(h, peer, peerText(model, peer), peer.state === 'synced'),
            button(h, 'Remove', Message.ClickedRemoveDevice({ id: peer.id }), {
              compact: true,
              disabled: isBusy(model) || !peer.removable,
              label: `Remove ${peer.name}`,
            }),
          ),
      ),
    ),
    sync.issue !== undefined && warningLine(h, sync.issue),
    muted(
      h,
      sync.peers.length === 0
        ? 'Pair another Mac or PC to keep the same plans on both. They sync directly on your network, without a server. Pairing never ends a plan early.'
        : `Paired devices have the same plans. A request to end a plan goes to all of them.${
            sync.peers.every((peer) => peer.removable)
              ? ''
              : ' You can remove a device after the active plans end on both.'
          }`,
    ),
  );
};

export const addDevice = (h: H, model: Model) =>
  sheet(h, 'add-device-title', 'alert', Message.ClosedDialog()).children(
    h.h2.id('add-device-title').class('display display-2').children('Add a device'),
    h.p('Open Hard Pause on the other device and go to Settings. Then choose it here.'),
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
            h.li('Connect both devices to the same network.'),
            h.li('On Windows, set the network to Private.'),
            h.li('On Linux, a firewall must let Hard Pause through.'),
          ),
      ),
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
      .children(
        failed
          ? `Not paired with ${name}`
          : pairing.stage === 'compare'
            ? `Pair with ${name}?`
            : `Pairing with ${name}`,
      ),
    pairing.stage === 'connecting' && spinner(h, 'Connecting…'),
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
          'After pairing, both devices have the same plans. A request to end a plan goes to both.',
        ),
      ],
    pairing.stage === 'confirmed' && spinner(h, `Now confirm on ${name}…`),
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
            'The two devices stop syncing. New plans and websites stay on the device where you add them.',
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
  muted(
    h,
    'A request to end this plan goes to all paired devices. Each one counts the wait itself, so syncing never ends a plan early.',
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
          : `${only.name} is away · syncs when it is on this network`;
  return h.p
    .class('sync-line small', synced === peers.length ? 'accent' : 'muted')
    .children(icon(h, 'link'), h.span(text));
};
