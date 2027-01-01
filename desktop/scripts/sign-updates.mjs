// Signs the update files of a release and writes latest.json, which the app reads to find
// updates.
//
//   sign-updates.mjs <folder with the files> <version>    (private key on standard input)
//
// The private key is a base64 Ed25519 seed. The signatures are in the minisign format, which
// also signs the file name: the service reads the version from it.
import { createHash, createPrivateKey, createPublicKey, sign } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const [folder, version] = process.argv.slice(2);
const FILES = {
  'darwin-universal': `HardPause_${version}_macos.zip`,
  'windows-x86_64': `HardPause_${version}_x64-setup.exe`,
  'linux-x86_64': `HardPause_${version}_amd64.deb`,
};
const RELEASES = 'https://github.com/manuel-huez/hard-pause/releases/download';

const seed = Buffer.from(readFileSync(0, 'utf8').trim(), 'base64');
if (seed.length !== 32) throw new Error('The private key is not an Ed25519 seed');
const key = createPrivateKey({
  key: Buffer.concat([Buffer.from('302e020100300506032b657004220420', 'hex'), seed]),
  format: 'der',
  type: 'pkcs8',
});
// "Ed", the key ID (8 bytes), then the key.
const published = Buffer.from(
  readFileSync(new URL('../update-key.pub', import.meta.url), 'utf8').trim(),
  'base64',
);
const own = createPublicKey(key).export({ format: 'der', type: 'spki' }).subarray(-32);
if (!own.equals(published.subarray(10)))
  throw new Error('The private key is not the one of update-key.pub');

function signature(name) {
  const digest = createHash('blake2b512')
    .update(readFileSync(join(folder, name)))
    .digest();
  const signed = sign(null, digest, key);
  const comment = `timestamp:${Math.floor(Date.now() / 1000)}\tfile:${name}`;
  const text = [
    'untrusted comment: Hard Pause update',
    Buffer.concat([Buffer.from('ED'), published.subarray(2, 10), signed]).toString('base64'),
    `trusted comment: ${comment}`,
    sign(null, Buffer.concat([signed, Buffer.from(comment)]), key).toString('base64'),
  ];
  return Buffer.from(`${text.join('\n')}\n`).toString('base64');
}

const platforms = {};
for (const [platform, name] of Object.entries(FILES)) {
  platforms[platform] = { signature: signature(name), url: `${RELEASES}/v${version}/${name}` };
  writeFileSync(join(folder, `${name}.sig`), platforms[platform].signature);
}
const manifest = {
  version,
  notes: `Hard Pause ${version}`,
  pub_date: new Date().toISOString(),
  platforms,
};
writeFileSync(join(folder, 'latest.json'), `${JSON.stringify(manifest, null, 2)}\n`);
