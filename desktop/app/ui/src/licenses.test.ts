import { expect, it } from 'vitest';
import { licenses } from '../vite.config.ts';

it('the build ships the font and mascot licenses', () => {
  const emitted = new Map<string, number>();
  const generateBundle = licenses().generateBundle as unknown as (this: {
    emitFile: (file: { fileName: string; source: Uint8Array }) => void;
  }) => void;
  generateBundle.call({
    emitFile: ({ fileName, source }) => emitted.set(fileName, source.length),
  });
  expect([...emitted.keys()]).toEqual([
    'licenses/Recursive-OFL.txt',
    'licenses/mascot-LICENSE.txt',
    'licenses/mascot-NOTICE.txt',
  ]);
  expect([...emitted.values()].every((length) => length > 0)).toBe(true);
});
