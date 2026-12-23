import { describe, expect, it } from 'vitest';
import { countdown, longDuration, phaseDetail, phaseStatus } from './format.ts';

describe('countdown', () => {
  it('uses minutes and seconds under an hour, rounding up', () => {
    expect(countdown(0)).toBe('0m 00s');
    expect(countdown(4.2)).toBe('0m 05s');
    expect(countdown(59 * 60 + 59)).toBe('59m 59s');
  });

  it('uses hours and minutes under a day', () => {
    expect(countdown(3_600)).toBe('1h 00m');
    expect(countdown(23 * 3_600 + 5 * 60 + 30)).toBe('23h 05m');
  });

  it('uses days and hours from one day', () => {
    expect(countdown(86_400)).toBe('1d 0h');
    expect(countdown(3 * 86_400 + 7 * 3_600 + 59)).toBe('3d 7h');
  });

  it('never shows a negative time', () => {
    expect(countdown(-10)).toBe('0m 00s');
  });
});

describe('longDuration', () => {
  it('picks the largest unit that divides evenly', () => {
    expect(longDuration(86_400)).toBe('1 day');
    expect(longDuration(2 * 86_400)).toBe('2 days');
    expect(longDuration(3_600)).toBe('1 hour');
    expect(longDuration(90 * 60)).toBe('90 minutes');
    expect(longDuration(60)).toBe('1 minute');
  });

  it('shows at least one minute', () => {
    expect(longDuration(0)).toBe('1 minute');
    expect(longDuration(30)).toBe('1 minute');
  });
});

describe('phase text', () => {
  it('ticks the countdown locally from the snapshot', () => {
    const phase = { kind: 'waitingForFullUnlock', remaining: 120 } as const;
    expect(phaseStatus(phase, 0)).toBe('Plan ends in 2m 00s');
    expect(phaseStatus(phase, 30)).toBe('Plan ends in 1m 30s');
    expect(phaseStatus(phase, 500)).toBe('Plan ends in 0m 00s');
  });

  it('shows a pending end during a break', () => {
    expect(phaseStatus({ kind: 'breakActive', remaining: 600 }, 0)).toBe(
      'On a break · 10m 00s left',
    );
    expect(
      phaseStatus({ kind: 'breakActive', remaining: 600, fullUnlockRemaining: 7_200 }, 0),
    ).toBe('On a break · plan ends in 2h 00m');
  });

  it('shows the fixed end only when the plan has one', () => {
    expect(phaseDetail({ kind: 'active' }, 0)).toBeUndefined();
    expect(phaseDetail({ kind: 'active', naturalEndRemaining: 90_000 }, 0)).toBe(
      'Ends by itself in 1d 1h',
    );
  });
});
