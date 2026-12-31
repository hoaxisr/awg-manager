import { describe, it, expect } from 'vitest';
import {
  classifyRuleSimplicity,
  complexRuleEditMessage,
  isCustomInlineRuleSetTag,
  isSystemRule,
  singleRuleSetTagFromTemplateId,
  templateIdForExternalRuleSetTag,
} from './simpleRule';
import type { SingboxRouterPreset, SingboxRouterRule, SingboxRouterRuleSet } from '$lib/types';

const presets: SingboxRouterPreset[] = [
  {
    id: 'discord',
    name: 'Discord',
    ruleSets: [{ tag: 'geosite-discord', url: 'https://example.com/discord.srs' }],
    rules: [{ ruleSetRef: 'geosite-discord', actionTarget: 'tunnel' }],
  },
];

const ruleSets: SingboxRouterRuleSet[] = [
  { tag: 'custom-1', type: 'inline', rules: [{ domain_suffix: ['a.com'] }] },
  { tag: 'neo-demo', type: 'inline', rules: [{ domain_suffix: ['b.com'] }] },
  { tag: 'geosite-discord', type: 'remote', url: 'https://example.com/discord.srs' },
  { tag: 'geoip-ru', type: 'local', path: '/data/geoip-ru.srs' },
];

describe('isSystemRule', () => {
  it('recognizes the system route-options UDP-timeout rule', () => {
    expect(isSystemRule({ action: 'route-options', network: 'udp', udp_timeout: '1h' })).toBe(true);
  });
  it('recognizes sniff / hijack-dns / private-bypass', () => {
    expect(isSystemRule({ action: 'sniff' })).toBe(true);
    expect(isSystemRule({ action: 'hijack-dns', protocol: 'dns' })).toBe(true);
    expect(isSystemRule({ ip_is_private: true, outbound: 'direct' })).toBe(true);
    expect(isSystemRule({ ip_is_private: true, outbound: 'lan-custom' })).toBe(true);
  });
  it('does not treat a plain rule-set route rule as system', () => {
    expect(isSystemRule({ rule_set: ['user-set'], action: 'route', outbound: 'user-proxy' })).toBe(false);
    expect(isSystemRule({
      rule_set: ['user-set'], action: 'route', outbound: 'user-proxy', source_ip_cidr: ['192.168.1.5/32'],
    })).toBe(false);
  });
  it('protects only the exact Autolist owner', () => {
    expect(isSystemRule({ rule_set: ['awgm-autolist'], action: 'route', outbound: 'awgm-autolist-target' })).toBe(true);
    expect(isSystemRule({ rule_set: ['awgm-autolist'], outbound: 'awgm-autolist-target' })).toBe(true);
    expect(isSystemRule({
      rule_set: ['awgm-autolist'], action: 'route', outbound: 'awgm-autolist-target', source_ip_cidr: ['192.168.1.5/32'],
    })).toBe(false);
    expect(isSystemRule({
      rule_set: ['awgm-autolist'], action: 'route', outbound: 'awgm-autolist-target', awgm_managed: 'other',
    })).toBe(false);
  });
  it('does not treat a plain user route-options-less rule as system', () => {
    expect(isSystemRule({ domain_suffix: ['x.com'], outbound: 'proxy' })).toBe(false);
    // route-options without the udp network scope is not the system rule
    expect(isSystemRule({ action: 'route-options', network: 'tcp' })).toBe(false);
  });
  // A route-options system rule must fall out of the simple editor (expert-only).
  it('classifies the system route-options rule as complex', () => {
    expect(classifyRuleSimplicity({ action: 'route-options', network: 'udp', udp_timeout: '1h' })).toEqual({
      simple: false,
    });
  });
});

describe('classifyRuleSimplicity — простые', () => {
  it('inline-text: domain_suffix', () => {
    expect(classifyRuleSimplicity({ domain_suffix: ['x.com'], outbound: 'direct' }, ruleSets)).toEqual({
      simple: true,
      kind: 'inline-text',
    });
  });

  it('custom label keeps a simple rule simple', () => {
    expect(
      classifyRuleSimplicity({ domain_suffix: ['x.com'], outbound: 'direct', label: 'My Rule' }, ruleSets),
    ).toEqual({
      simple: true,
      kind: 'inline-text',
    });
    expect(
      classifyRuleSimplicity({ rule_set: ['geosite-discord'], outbound: 'warp', label: 'Voice Chat' }, ruleSets),
    ).toEqual({
      simple: true,
      kind: 'external',
      externalRuleSetTag: 'geosite-discord',
    });
  });

  it('inline-text: ip_cidr', () => {
    expect(classifyRuleSimplicity({ ip_cidr: ['10.0.0.0/8'] }, ruleSets)).toEqual({
      simple: true,
      kind: 'inline-text',
    });
  });

  it('inline-set: custom-N', () => {
    expect(classifyRuleSimplicity({ rule_set: ['custom-1'], outbound: 'warp' }, ruleSets)).toEqual({
      simple: true,
      kind: 'inline-set',
      inlineRuleSetTag: 'custom-1',
    });
  });

  it('inline-set: именованный', () => {
    expect(classifyRuleSimplicity({ rule_set: ['neo-demo'], outbound: 'warp' }, ruleSets)).toEqual({
      simple: true,
      kind: 'inline-set',
      inlineRuleSetTag: 'neo-demo',
    });
  });

  it('external: remote srs', () => {
    expect(classifyRuleSimplicity({ rule_set: ['geosite-discord'], outbound: 'warp' }, ruleSets)).toEqual({
      simple: true,
      kind: 'external',
      externalRuleSetTag: 'geosite-discord',
    });
  });

  it('external: local srs', () => {
    expect(classifyRuleSimplicity({ rule_set: ['geoip-ru'], outbound: 'direct' }, ruleSets)).toEqual({
      simple: true,
      kind: 'external',
      externalRuleSetTag: 'geoip-ru',
    });
  });
});

describe('classifyRuleSimplicity — сложные', () => {
  it('системные: sniff', () => {
    expect(classifyRuleSimplicity({ action: 'sniff' }, ruleSets)).toEqual({ simple: false });
  });

  it('системные: hijack-dns', () => {
    expect(classifyRuleSimplicity({ action: 'hijack-dns' }, ruleSets)).toEqual({ simple: false });
  });

  it('системные: ip_is_private + direct', () => {
    expect(classifyRuleSimplicity({ ip_is_private: true, outbound: 'direct' }, ruleSets)).toEqual({
      simple: false,
    });
  });

  it('port на rule', () => {
    expect(classifyRuleSimplicity({ domain_suffix: ['x.com'], port: [443] }, ruleSets).simple).toBe(false);
  });

  it('source_ip_cidr на rule', () => {
    expect(
      classifyRuleSimplicity({ domain_suffix: ['x.com'], source_ip_cidr: ['1.1.1.1'] }, ruleSets).simple,
    ).toBe(false);
  });

  it('domain_keyword на rule (неизвестное поле)', () => {
    expect(
      classifyRuleSimplicity({ domain_keyword: ['ads'] } as SingboxRouterRule, ruleSets).simple,
    ).toBe(false);
  });

  it('domain_regex на rule (неизвестное поле)', () => {
    expect(
      classifyRuleSimplicity({ domain_regex: ['.*\\.ads\\.'] } as SingboxRouterRule, ruleSets).simple,
    ).toBe(false);
  });

  it('domain (exact) на rule (неизвестное поле)', () => {
    expect(
      classifyRuleSimplicity({ domain: ['exact.host'] }, ruleSets).simple,
    ).toBe(false);
  });

  it('protocol на rule', () => {
    expect(classifyRuleSimplicity({ protocol: 'quic', outbound: 'direct' }, ruleSets).simple).toBe(false);
  });

  it('ip_is_private с не-direct outbound', () => {
    expect(
      classifyRuleSimplicity({ ip_is_private: true, domain_suffix: ['x.com'], outbound: 'warp' }, ruleSets)
        .simple,
    ).toBe(false);
  });

  it('logical rule (type/mode/rules)', () => {
    expect(
      classifyRuleSimplicity(
        { type: 'logical', mode: 'or', rules: [{ domain_suffix: ['x.com'] }], outbound: 'warp' },
        ruleSets,
      ).simple,
    ).toBe(false);
  });

  it('текст + rule_set', () => {
    expect(
      classifyRuleSimplicity({ domain_suffix: ['x.com'], rule_set: ['custom-1'] }, ruleSets).simple,
    ).toBe(false);
  });

  it('два rule_set', () => {
    expect(classifyRuleSimplicity({ rule_set: ['custom-1', 'geosite-discord'] }, ruleSets).simple).toBe(false);
  });

  it('пустое правило', () => {
    expect(classifyRuleSimplicity({ outbound: 'direct' }, ruleSets).simple).toBe(false);
  });

  it('rule_set без записи в config', () => {
    expect(classifyRuleSimplicity({ rule_set: ['missing-set'] }, ruleSets).simple).toBe(false);
  });

  it('только rule_set без известного типа (orphan tag в map)', () => {
    expect(classifyRuleSimplicity({ rule_set: ['orphan'] }, []).simple).toBe(false);
  });
});

describe('isCustomInlineRuleSetTag', () => {
  it.each([
    ['custom-1', true],
    ['custom-42', true],
    ['CUSTOM-3', true],
    ['custom', false],
    ['custom-', false],
    ['custom-x', false],
    ['neo-demo', false],
    ['my-custom-1', false],
  ])('%s → %s', (tag, expected) => {
    expect(isCustomInlineRuleSetTag(tag)).toBe(expected);
  });
});

describe('template helpers', () => {
  it('templateIdForExternalRuleSetTag: preset match', () => {
    expect(templateIdForExternalRuleSetTag('geosite-discord', presets)).toBe('svc:discord');
  });

  it('templateIdForExternalRuleSetTag: fallback rs:', () => {
    expect(templateIdForExternalRuleSetTag('geosite-ads', [])).toBe('rs:geosite-ads');
  });

  it('singleRuleSetTagFromTemplateId: svc:', () => {
    expect(singleRuleSetTagFromTemplateId('svc:discord', presets)).toBe('geosite-discord');
  });

  it('singleRuleSetTagFromTemplateId: rs:', () => {
    expect(singleRuleSetTagFromTemplateId('rs:foo', presets)).toBe('foo');
  });

  it('singleRuleSetTagFromTemplateId: unknown → undefined', () => {
    expect(singleRuleSetTagFromTemplateId('bad:id', presets)).toBeUndefined();
    expect(singleRuleSetTagFromTemplateId('svc:missing', presets)).toBeUndefined();
  });
});

describe('complexRuleEditMessage', () => {
  it('непустая строка для UI', () => {
    expect(complexRuleEditMessage()).toMatch(/экспертном режиме/i);
  });
});
