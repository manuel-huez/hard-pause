import { describe, expect, it } from 'vitest';
import {
  allowedDomain,
  classifyWebsite,
  isLiteralIPAddress,
  networkDomains,
  normalizeDomain,
  parsePattern,
  websiteRows,
} from './rules.ts';

// Cases from core/rust/tests/policy.rs, so the editor agrees with the service.
describe('rules', () => {
  it('normalizes domains like the service', () => {
    expect(normalizeDomain(' HTTPS://WWW.Example.COM/path ')).toBe('www.example.com');
    expect(normalizeDomain('https://[2001:db8::1]/path')).toBe('2001:db8::1');
    expect(normalizeDomain('ex%61mple.com:65536')).toBe('example.com');
    expect(normalizeDomain('example.com:bogus')).toBeUndefined();
    expect(normalizeDomain('e\u0301.example')).toBe('é.example');
  });

  it('canonicalizes a scoped pattern without broadening it', () => {
    expect(parsePattern(' HTTPS://*.Example.COM:0443/r/Focus/ ')?.canonical).toBe(
      'https://*.example.com:443/r/Focus',
    );
    expect(networkDomains('*.example.com')).toEqual(['www.example.com']);
    expect(networkDomains('*.example.com/videos')).toEqual([]);
  });

  it('turns a whole site into a domain with subdomains and anything else into a pattern', () => {
    expect(classifyWebsite('Example.com')).toEqual({
      kind: 'domain',
      domain: 'example.com',
      wildcard: '*.example.com',
    });
    expect(classifyWebsite('reddit.com/r/focus')).toEqual({
      kind: 'pattern',
      pattern: 'reddit.com/r/focus',
    });
    expect(classifyWebsite('*.example.com')).toEqual({ kind: 'pattern', pattern: '*.example.com' });
    expect(classifyWebsite('ftp://example.com')).toBeUndefined();
    expect(classifyWebsite('user@example.com')).toBeUndefined();
  });

  it('allows only whole domains, never IP addresses', () => {
    expect(allowedDomain('docs.example.com')).toBe('docs.example.com');
    expect(allowedDomain('192.168.1.1')).toBeUndefined();
    expect(isLiteralIPAddress('192.168.01.1')).toBe(false);
    expect(isLiteralIPAddress('::1')).toBe(true);
  });

  it('folds a domain and its subdomain pattern into one row', () => {
    expect(websiteRows(['example.com'], ['*.example.com', 'news.com/sports'])).toEqual([
      { title: 'example.com', includesSubdomains: true },
      { title: 'news.com/sports', includesSubdomains: false },
    ]);
  });
});
