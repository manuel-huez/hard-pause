// Website rule parsing. Ports `core/rust/src/policy.rs` so the editor classifies
// input exactly as the service validates it. The service validates again.

const MAXIMUM_URL_PATTERN_LENGTH = 4_096;

const segmenter = new Intl.Segmenter(undefined, { granularity: 'grapheme' });
const graphemes = (value: string): Array<string> =>
  Array.from(segmenter.segment(value), (part) => part.segment);
export const graphemeCount = (value: string): number => graphemes(value).length;

const isIPv4 = (value: string): boolean => {
  const parts = value.split('.');
  return (
    parts.length === 4 &&
    parts.every(
      (part) => /^\d{1,3}$/.test(part) && Number(part) <= 255 && (part === '0' || part[0] !== '0'),
    )
  );
};

const isIPv6 = (value: string): boolean => {
  if (!/^[0-9a-fA-F:.]+$/.test(value)) return false;
  const halves = value.split('::');
  if (halves.length > 2) return false;
  const groups = (half: string) => (half === '' ? [] : half.split(':'));
  const head = groups(halves[0]!);
  const tail = halves.length === 2 ? groups(halves[1]!) : [];
  const all = [...head, ...tail];
  let count = 0;
  for (const [index, group] of all.entries()) {
    if (index === all.length - 1 && group.includes('.')) {
      if (!isIPv4(group)) return false;
      count += 2;
    } else if (/^[0-9a-fA-F]{1,4}$/.test(group)) {
      count += 1;
    } else {
      return false;
    }
  }
  return halves.length === 2 ? count < 8 : count === 8;
};

export const isLiteralIPAddress = (value: string): boolean => isIPv4(value) || isIPv6(value);

const validDomainCharacter = (character: string): boolean => {
  if (character === '-') return true;
  const scalars = Array.from(character);
  return (
    /^[\p{Alphabetic}\p{N}]$/u.test(scalars[0] ?? '') &&
    scalars.slice(1).every((scalar) => /^[\p{Alphabetic}\p{N}\p{M}\u200c\u200d]$/u.test(scalar))
  );
};

const validPortSuffix = (suffix: string): boolean => /^:\d*$/.test(suffix);

const percentDecode = (value: string): string | undefined => {
  const bytes: Array<number> = [];
  for (let index = 0; index < value.length;) {
    if (value[index] === '%') {
      const hex = value.slice(index + 1, index + 3);
      if (!/^[0-9a-fA-F]{2}$/.test(hex)) return undefined;
      bytes.push(parseInt(hex, 16));
      index += 3;
    } else {
      const code = value.codePointAt(index)!;
      const character = String.fromCodePoint(code);
      bytes.push(...new TextEncoder().encode(character));
      index += character.length;
    }
  }
  try {
    return new TextDecoder('utf-8', { fatal: true }).decode(new Uint8Array(bytes));
  } catch {
    return undefined;
  }
};

const trimTrailingDots = (value: string): string => value.replace(/\.+$/, '');

/** The host of an address, without its scheme, user, port and path. */
const hostOf = (address: string): string | undefined => {
  let authority = address;
  const schemeEnd = address.indexOf('://');
  if (schemeEnd >= 0) {
    if (!/^[a-zA-Z][a-zA-Z0-9+.-]*$/.test(address.slice(0, schemeEnd))) return undefined;
    authority = address.slice(schemeEnd + 3);
  }
  authority = authority.split(/[/?#]/)[0]!;
  authority = authority.slice(authority.lastIndexOf('@') + 1);
  const bracketed = authority.startsWith('[');
  const end = authority.indexOf(bracketed ? ']' : ':');
  if (end < 0) return bracketed ? undefined : authority;
  const suffix = authority.slice(bracketed ? end + 1 : end);
  if (suffix !== '' && !validPortSuffix(suffix)) return undefined;
  return authority.slice(bracketed ? 1 : 0, end);
};

const isDomainName = (host: string): boolean =>
  host !== '' &&
  graphemeCount(host) <= 253 &&
  host.split('.').every((label) => {
    const characters = graphemes(label);
    return (
      label !== '' &&
      characters.length <= 63 &&
      !label.startsWith('-') &&
      !label.endsWith('-') &&
      characters.every(validDomainCharacter)
    );
  });

/** A canonical domain or literal IP, or `undefined` when the input is not one. */
export const normalizeDomain = (input: string): string | undefined => {
  const value = trimTrailingDots(input.trim().toLowerCase());
  if (value === '' || value.includes('*')) return undefined;
  if (isLiteralIPAddress(value)) return value;
  if (value.startsWith('[') && value.endsWith(']')) {
    const unwrapped = value.slice(1, -1);
    return isLiteralIPAddress(unwrapped) ? unwrapped : undefined;
  }
  const encoded = hostOf(value);
  const decoded = encoded === undefined ? undefined : percentDecode(encoded);
  if (decoded === undefined) return undefined;
  const host = trimTrailingDots(decoded.toLowerCase().normalize('NFC'));
  return isLiteralIPAddress(host) || isDomainName(host) ? host : undefined;
};

export interface ParsedPattern {
  readonly scheme: string | undefined;
  readonly host: string;
  readonly subdomains: boolean;
  readonly port: number | undefined;
  readonly resource: string | undefined;
  readonly canonical: string;
}

const parsePort = (input: string): number | undefined => {
  if (!/^\d+$/.test(input)) return undefined;
  const port = Number(input);
  return port > 0 && port <= 65_535 ? port : undefined;
};

type Authority = [host: string, subdomains: boolean, canonical: string, port: number | undefined];

const parseBracketedIPv6Authority = (authority: string): Authority | undefined => {
  const close = authority.indexOf(']');
  const host = authority.slice(1, close).toLowerCase();
  if (close < 0 || !isLiteralIPAddress(host)) return undefined;
  const suffix = authority.slice(close + 1);
  if (suffix === '') return [host, false, `[${host}]`, undefined];
  const port = suffix.startsWith(':') ? parsePort(suffix.slice(1)) : undefined;
  return port === undefined ? undefined : [host, false, `[${host}]`, port];
};

const parseAuthority = (authority: string): Authority | undefined => {
  if (authority.startsWith('[')) return parseBracketedIPv6Authority(authority);
  if (isLiteralIPAddress(authority)) {
    const host = authority.toLowerCase();
    return [host, false, host.includes(':') ? `[${host}]` : host, undefined];
  }
  let hostInput = authority;
  let port: number | undefined;
  const colon = authority.lastIndexOf(':');
  if (colon >= 0) {
    hostInput = authority.slice(0, colon);
    if (hostInput.includes(':')) return undefined;
    port = parsePort(authority.slice(colon + 1));
    if (port === undefined) return undefined;
  }
  if (hostInput.startsWith('*.')) {
    const suffix = normalizeDomain(hostInput.slice(2));
    if (suffix === undefined || isLiteralIPAddress(suffix) || suffix.includes(':'))
      return undefined;
    return [suffix, true, `*.${suffix}`, port];
  }
  if (hostInput.includes('*')) return undefined;
  const host = normalizeDomain(hostInput);
  if (host === undefined) return undefined;
  return [host, false, host.includes(':') ? `[${host}]` : host, port];
};

/** Parses a website pattern into its canonical form, or `undefined` when it is invalid. */
export const parsePattern = (input: string): ParsedPattern | undefined => {
  const value = input.trim();
  if (
    value === '' ||
    graphemeCount(value) > MAXIMUM_URL_PATTERN_LENGTH ||
    value.includes('\\') ||
    /[\s\u0000-\u001f\u007f]/u.test(value)
  ) {
    return undefined;
  }
  let scheme: string | undefined;
  let remainder = value;
  const schemeEnd = value.indexOf('://');
  if (schemeEnd >= 0) {
    scheme = value.slice(0, schemeEnd).toLowerCase();
    if (scheme !== 'http' && scheme !== 'https') return undefined;
    remainder = value.slice(schemeEnd + 3);
  }
  const resourceStart = remainder.search(/[/?#]/);
  const authority = resourceStart < 0 ? remainder : remainder.slice(0, resourceStart);
  let resource = resourceStart < 0 ? undefined : remainder.slice(resourceStart);
  if (resource !== undefined && /^[?#]/.test(resource)) resource = `/${resource}`;
  if (authority === '' || authority.includes('@')) return undefined;
  const parsed = parseAuthority(authority);
  if (parsed === undefined) return undefined;
  const [host, subdomains, canonicalHost, port] = parsed;
  if (resource === '/') resource = undefined;
  if (resource !== undefined && !/[*?#]/.test(resource)) {
    while (resource.length > 1 && resource.endsWith('/')) resource = resource.slice(0, -1);
  }
  const canonical = `${scheme === undefined ? '' : `${scheme}://`}${canonicalHost}${
    port === undefined ? '' : `:${port}`
  }${resource ?? ''}`;
  return { scheme, host, subdomains, port, resource, canonical };
};

/** The domain of an input that names a whole site, such as `example.com` or `https://example.com/`. */
export const exactDomain = (input: string): string | undefined => {
  const parsed = parsePattern(input);
  return parsed !== undefined &&
    !parsed.subdomains &&
    parsed.port === undefined &&
    parsed.resource === undefined
    ? parsed.host
    : undefined;
};

/** The `www.` host that a `*.host` pattern also blocks at the network level. */
export const networkDomains = (pattern: string): Array<string> => {
  const parsed = parsePattern(pattern);
  return parsed !== undefined &&
    parsed.subdomains &&
    parsed.scheme === undefined &&
    parsed.port === undefined &&
    parsed.resource === undefined &&
    parsed.host.includes('.')
    ? [`www.${parsed.host}`]
    : [];
};

export type ClassifiedWebsite =
  | { readonly kind: 'domain'; readonly domain: string; readonly wildcard: string | undefined }
  | { readonly kind: 'pattern'; readonly pattern: string };

/** An exact domain becomes a domain plus `*.domain`; anything else becomes a URL pattern. */
export const classifyWebsite = (input: string): ClassifiedWebsite | undefined => {
  const domain = exactDomain(input);
  if (domain !== undefined) {
    return { kind: 'domain', domain, wildcard: parsePattern(`*.${domain}`)?.canonical };
  }
  const pattern = parsePattern(input)?.canonical;
  return pattern === undefined ? undefined : { kind: 'pattern', pattern };
};

/** A whole domain for the allowed list: no IP address, no pattern. */
export const allowedDomain = (input: string): string | undefined => {
  const domain = normalizeDomain(input);
  return domain === undefined || isLiteralIPAddress(domain) ? undefined : domain;
};

const unique = (values: Iterable<string>): Array<string> => [...new Set(values)];

export interface Rules {
  readonly blockedDomains: ReadonlyArray<string>;
  readonly allowedDomains: ReadonlyArray<string>;
  readonly blockedAdultDomains: ReadonlyArray<string>;
  readonly adultRulesVersion?: number | undefined;
  readonly blockedURLPatterns: ReadonlyArray<string>;
  readonly blocksAdultWebsites: boolean;
}

/** Canonicalizes and dedupes rules, and adds `www.host` for every plain `*.host` pattern. */
export const normalizeRules = (rules: Rules): Rules => ({
  ...rules,
  blockedDomains: unique(
    [...rules.blockedDomains, ...rules.blockedURLPatterns.flatMap(networkDomains)].flatMap(
      (domain) => normalizeDomain(domain) ?? [],
    ),
  ),
  allowedDomains: unique(rules.allowedDomains.flatMap((domain) => normalizeDomain(domain) ?? [])),
  blockedURLPatterns: unique(
    rules.blockedURLPatterns.flatMap((pattern) => parsePattern(pattern)?.canonical ?? []),
  ),
});

/** Adds rules to an active plan's rules without removing any. */
export const addRules = (
  rules: Rules,
  domains: ReadonlyArray<string>,
  urlPatterns: ReadonlyArray<string>,
  adultWebsites: boolean,
): Rules => ({
  ...rules,
  blockedDomains: unique([
    ...rules.blockedDomains,
    ...domains,
    ...urlPatterns.flatMap(networkDomains),
  ]),
  blockedURLPatterns: unique([...rules.blockedURLPatterns, ...urlPatterns]),
  blocksAdultWebsites: rules.blocksAdultWebsites || adultWebsites,
});

export const sameRules = (a: Rules, b: Rules): boolean => {
  const same = (x: ReadonlyArray<string>, y: ReadonlyArray<string>) =>
    x.length === y.length && [...x].sort().join('\n') === [...y].sort().join('\n');
  return (
    same(a.blockedDomains, b.blockedDomains) &&
    same(a.allowedDomains, b.allowedDomains) &&
    same(a.blockedAdultDomains, b.blockedAdultDomains) &&
    same(a.blockedURLPatterns, b.blockedURLPatterns) &&
    a.blocksAdultWebsites === b.blocksAdultWebsites &&
    a.adultRulesVersion === b.adultRulesVersion
  );
};

export interface WebsiteRow {
  readonly title: string;
  readonly includesSubdomains: boolean;
}

/** One row per website: a domain with its `*.domain` and `www.` alias folded in, then other patterns. */
export const websiteRows = (
  domains: ReadonlyArray<string>,
  patterns: ReadonlyArray<string>,
): Array<WebsiteRow> => {
  const domainSet = new Set(domains);
  const patternSet = new Set(patterns);
  const seen = new Set<string>();
  const rows: Array<WebsiteRow> = [];
  for (const domain of domains) {
    if (seen.has(domain)) continue;
    seen.add(domain);
    const root = domain.startsWith('www.') && domain.length > 4 ? domain.slice(4) : undefined;
    if (root !== undefined && domainSet.has(root) && patternSet.has(`*.${root}`)) continue;
    rows.push({ title: domain, includesSubdomains: patternSet.has(`*.${domain}`) });
  }
  for (const pattern of patterns) {
    if (seen.has(pattern)) continue;
    seen.add(pattern);
    if (pattern.startsWith('*.') && pattern.length > 2 && domainSet.has(pattern.slice(2))) continue;
    rows.push({ title: pattern, includesSubdomains: false });
  }
  return rows;
};
