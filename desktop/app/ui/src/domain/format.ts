import type { Block, Draft, Phase } from './model.ts';
import { websiteRows } from './rules.ts';

/** `Xd Yh` with days, `Xh MMm` with hours, otherwise `Mm SSs`. Rounds up to the next second. */
export const countdown = (seconds: number): string => {
  const total = Math.max(0, Math.ceil(seconds));
  const days = Math.floor(total / 86_400);
  const hours = Math.floor((total % 86_400) / 3_600);
  const minutes = Math.floor((total % 3_600) / 60);
  const rest = total % 60;
  const two = (value: number) => String(value).padStart(2, '0');
  if (days > 0) return `${days}d ${hours}h`;
  if (hours > 0) return `${hours}h ${two(minutes)}m`;
  return `${minutes}m ${two(rest)}s`;
};

/** "N days", "N hours" or "N minutes": the largest unit that divides evenly, at least 1 minute. */
export const longDuration = (seconds: number): string => {
  const minutes = Math.max(1, Math.trunc(seconds / 60));
  const plural = (count: number, unit: string) => `${count} ${unit}${count === 1 ? '' : 's'}`;
  if (minutes % 1_440 === 0) return plural(minutes / 1_440, 'day');
  if (minutes % 60 === 0) return plural(minutes / 60, 'hour');
  return plural(minutes, 'minute');
};

const left = (remaining: number, elapsed: number) => countdown(Math.max(0, remaining - elapsed));

/** The status line for a plan, `elapsed` seconds after its snapshot arrived. */
export const phaseStatus = (phase: Phase, elapsed: number): string => {
  switch (phase.kind) {
    case 'inactive':
      return 'Not active';
    case 'active':
      return 'Active';
    case 'waitingForBreak':
      return `Break in ${left(phase.remaining, elapsed)}`;
    case 'waitingForFullUnlock':
      return `Plan ends in ${left(phase.remaining, elapsed)}`;
    case 'breakActive':
      return phase.fullUnlockRemaining === undefined
        ? `On a break · ${left(phase.remaining, elapsed)} left`
        : `On a break · plan ends in ${left(phase.fullUnlockRemaining, elapsed)}`;
  }
};

export const phaseDetail = (phase: Phase, elapsed: number): string | undefined =>
  phase.kind === 'inactive' || phase.naturalEndRemaining === undefined
    ? undefined
    : `Ends by itself in ${left(phase.naturalEndRemaining, elapsed)}`;

/** How much of the current wait, break or fixed duration is over, from 0 to 1. */
export const phaseProgress = ({ draft, phase }: Block, elapsed: number): number | undefined => {
  const over = (remaining: number, total: number) =>
    Math.min(1, Math.max(0, 1 - (remaining - elapsed) / total));
  switch (phase.kind) {
    case 'inactive':
      return undefined;
    case 'active':
      return phase.naturalEndRemaining === undefined || draft.elapsedDuration === undefined
        ? undefined
        : over(phase.naturalEndRemaining, draft.elapsedDuration);
    case 'waitingForBreak':
      return over(phase.remaining, draft.breakDelay);
    case 'waitingForFullUnlock':
      return over(phase.remaining, draft.fullUnlockDelay);
    case 'breakActive':
      return phase.fullUnlockRemaining === undefined
        ? over(phase.remaining, draft.breakDuration)
        : over(phase.fullUnlockRemaining, draft.fullUnlockDelay);
  }
};

export const phaseIcon = (phase: Phase): string => {
  switch (phase.kind) {
    case 'inactive':
      return 'circle';
    case 'active':
      return 'shield';
    case 'waitingForBreak':
    case 'waitingForFullUnlock':
      return 'hourglass';
    case 'breakActive':
      return 'cup';
  }
};

export const modeName = (draft: Draft): string =>
  draft.protectionMode === 'softLock' ? 'Pause' : 'Hard Pause';

export const allowsBreaks = (draft: Draft): boolean => draft.protectionMode === 'softLock';

export const canRequestBreak = (block: Block): boolean =>
  allowsBreaks(block.draft) && block.phase.kind === 'active';

export const canCancelBreak = (block: Block): boolean =>
  allowsBreaks(block.draft) && block.phase.kind === 'waitingForBreak';

export const canRequestEnd = (block: Block): boolean =>
  allowsBreaks(block.draft)
    ? block.phase.kind === 'breakActive' && block.phase.fullUnlockRemaining === undefined
    : block.phase.kind === 'active';

export const blockWebsites = (draft: Draft) =>
  websiteRows(
    [...draft.rules.blockedDomains, ...draft.rules.blockedAdultDomains],
    draft.rules.blockedURLPatterns,
  );

/** "Pause · 3 websites · Adult websites" */
export const ruleSummary = (draft: Draft): string => {
  const sites = blockWebsites(draft).length;
  return [
    modeName(draft),
    sites > 0 ? `${sites} website${sites === 1 ? '' : 's'}` : undefined,
    draft.rules.blocksAdultWebsites ? 'Adult websites' : undefined,
  ]
    .filter((part) => part !== undefined)
    .join(' · ');
};

export const breakConfirmation = (draft: Draft): string =>
  `“${draft.name}” keeps blocking for ${longDuration(draft.breakDelay)}. Then your break starts and lasts ${longDuration(draft.breakDuration)}. You can cancel while you wait.`;

const dateTimeFormat = new Intl.DateTimeFormat(undefined, {
  dateStyle: 'medium',
  timeStyle: 'short',
});

/** `milliseconds` since 1970. */
export const dateTime = (milliseconds: number): string =>
  dateTimeFormat.format(new Date(milliseconds));
