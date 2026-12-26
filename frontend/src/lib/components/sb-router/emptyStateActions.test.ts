import { describe, it, expect, vi, beforeEach } from 'vitest';

vi.mock('$lib/api/client', () => ({
  api: {
    singboxRouterSwitchMode: vi.fn(),
    singboxRouterPutRouteFinal: vi.fn(),
    singboxRouterListDNSServers: vi.fn(async () => []),
    singboxRouterAddDNSServer: vi.fn(),
    singboxRouterUpdateDNSServer: vi.fn(),
    singboxRouterListRules: vi.fn(async () => []),
    singboxRouterListRuleSets: vi.fn(async () => []),
    singboxRouterListDNSRules: vi.fn(async () => []),
    singboxRouterAddDNSRule: vi.fn(),
    singboxRouterUpdateDNSRule: vi.fn(),
    singboxRouterDeleteDNSRule: vi.fn(),
    singboxRouterMoveDNSRule: vi.fn(),
    singboxRouterGetDNSGlobals: vi.fn(async () => ({ final: '', strategy: 'ipv4_only' })),
    singboxRouterPutDNSGlobals: vi.fn(),
  },
}));

vi.mock('./addWizardActions', () => ({
  submitWizard: vi.fn(async () => ({ successes: ['svc:netflix'], failures: [] })),
}));

vi.mock('./settingsActions', () => ({
  mergeAndSaveSettings: vi.fn(async () => {}),
}));

vi.mock('$lib/stores/singboxRouter', () => {
  const settings = { subscribe: vi.fn(() => () => {}) };
  return {
    singboxRouter: {
      settings,
      loadAll: vi.fn(async () => {}),
    },
  };
});

import { api } from '$lib/api/client';
import { singboxRouter } from '$lib/stores/singboxRouter';
import { submitWizard } from './addWizardActions';
import { mergeAndSaveSettings } from './settingsActions';
import {
  finishSetup,
  ensureTunnelDnsInfra,
  syncTunnelDnsRule,
  ensureLanNamesRule,
  removeLanNamesRule,
  isDnsAddressFilterRuleSet,
} from './emptyStateActions';

describe('emptyStateActions', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('finishSetup: правила(tunnel) → final=direct → bake defaults(all) → switch(tproxy) → loadAll', async () => {
    const empty = { rulesList: '' };
    const res = await finishSetup({
      tunnelTag: 'wg-nl',
      selectedTemplates: ['svc:netflix'],
      customFields: empty,
      groups: [],
      existingRuleSetTags: [],
    });
    expect(submitWizard).toHaveBeenCalledWith(
      expect.objectContaining({ outboundCategory: 'tunnel', tunnelTags: ['wg-nl'], selectedTemplates: ['svc:netflix'] }),
    );
    expect(api.singboxRouterPutRouteFinal).toHaveBeenCalledWith('direct');
    expect(api.singboxRouterPutDNSGlobals).toHaveBeenCalledWith(
      expect.objectContaining({ final: 'dns-direct' }),
    );
    expect(api.singboxRouterSwitchMode).toHaveBeenCalledWith('tproxy');
    expect(mergeAndSaveSettings).toHaveBeenCalledWith(
      expect.objectContaining({ deviceMode: 'all', wanAutoDetect: true, wanInterface: '', snifferEnabled: true }),
    );
    expect(api.singboxRouterSwitchMode).toHaveBeenCalledWith('tproxy');
    expect(singboxRouter.loadAll).toHaveBeenCalled();
    expect(res.successes).toContain('svc:netflix');
  });
});

describe('syncTunnelDnsRule', () => {
  beforeEach(() => vi.clearAllMocks());

  it('туннельные правила → upsert union в dns-tunnel (add, если правила нет)', async () => {
    (api.singboxRouterListDNSServers as ReturnType<typeof vi.fn>).mockResolvedValue([
      { tag: 'dns-tunnel', type: 'udp', server: '9.9.9.9', detour: 'wg-nl' },
    ]);
    (api.singboxRouterListRules as ReturnType<typeof vi.fn>).mockResolvedValue([
      { rule_set: ['geosite-netflix'], outbound: 'wg-nl', action: 'route' },
      { domain_suffix: ['x.com'], outbound: 'wg-nl', action: 'route' },
      { rule_set: ['ads'], action: 'reject' },
      { domain_suffix: ['y.com'], outbound: 'direct', action: 'route' },
    ]);
    (api.singboxRouterListDNSRules as ReturnType<typeof vi.fn>).mockResolvedValue([]);
    await syncTunnelDnsRule();
    expect(api.singboxRouterAddDNSRule).toHaveBeenCalledWith(
      expect.objectContaining({ rule_set: ['geosite-netflix'], domain_suffix: ['x.com'], server: 'dns-tunnel' }),
    );
  });

  it('существующее dns-tunnel правило обновляется (не добавляется); лишние удаляются', async () => {
    (api.singboxRouterListDNSServers as ReturnType<typeof vi.fn>).mockResolvedValue([
      { tag: 'dns-tunnel', type: 'udp', server: '9.9.9.9', detour: 'wg-nl' },
    ]);
    (api.singboxRouterListRules as ReturnType<typeof vi.fn>).mockResolvedValue([
      { rule_set: ['geosite-netflix'], outbound: 'wg-nl', action: 'route' },
    ]);
    (api.singboxRouterListDNSRules as ReturnType<typeof vi.fn>).mockResolvedValue([
      { rule_set: ['old'], server: 'dns-tunnel' },
      { domain_suffix: ['z.com'], server: 'other' },
      { rule_set: ['dup'], server: 'dns-tunnel' },
    ]);
    await syncTunnelDnsRule();
    expect(api.singboxRouterUpdateDNSRule).toHaveBeenCalledWith(
      0,
      expect.objectContaining({ rule_set: ['geosite-netflix'], server: 'dns-tunnel' }),
      { rule_set: ['old'], server: 'dns-tunnel' },
    );
    expect(api.singboxRouterDeleteDNSRule).toHaveBeenCalledWith(2, { rule_set: ['dup'], server: 'dns-tunnel' });
    expect(api.singboxRouterAddDNSRule).not.toHaveBeenCalled();
  });

  it('managed-правила пресета (server=dns-tunnel) не трогаем — правим только своё', async () => {
    (api.singboxRouterListDNSServers as ReturnType<typeof vi.fn>).mockResolvedValue([
      { tag: 'dns-tunnel', type: 'udp', server: '9.9.9.9', detour: 'wg-nl' },
    ]);
    (api.singboxRouterListRules as ReturnType<typeof vi.fn>).mockResolvedValue([
      { rule_set: ['geosite-netflix'], outbound: 'wg-nl', action: 'route' },
    ]);
    (api.singboxRouterListDNSRules as ReturnType<typeof vi.fn>).mockResolvedValue([
      { tag: 'awgm-dns-rp', action: 'evaluate', server: 'dns-tunnel' },
      { rule_set: ['old'], server: 'dns-tunnel' },
    ]);
    await syncTunnelDnsRule();
    expect(api.singboxRouterUpdateDNSRule).toHaveBeenCalledTimes(1);
    expect(api.singboxRouterUpdateDNSRule).toHaveBeenCalledWith(
      1,
      expect.objectContaining({ rule_set: ['geosite-netflix'], server: 'dns-tunnel' }),
      { rule_set: ['old'], server: 'dns-tunnel' },
    );
    expect(api.singboxRouterDeleteDNSRule).not.toHaveBeenCalled();
  });

  it('есть только managed-правило → добавляем своё, а не переписываем чужое', async () => {
    (api.singboxRouterListDNSServers as ReturnType<typeof vi.fn>).mockResolvedValue([
      { tag: 'dns-tunnel', type: 'udp', server: '9.9.9.9', detour: 'wg-nl' },
    ]);
    (api.singboxRouterListRules as ReturnType<typeof vi.fn>).mockResolvedValue([
      { rule_set: ['geosite-netflix'], outbound: 'wg-nl', action: 'route' },
    ]);
    (api.singboxRouterListDNSRules as ReturnType<typeof vi.fn>).mockResolvedValue([
      { tag: 'awgm-dns-rp', action: 'evaluate', server: 'dns-tunnel' },
      { match_response: 'awgm-dns-rp', server: 'dns-tunnel' },
    ]);
    await syncTunnelDnsRule();
    expect(api.singboxRouterAddDNSRule).toHaveBeenCalledWith(
      expect.objectContaining({ rule_set: ['geosite-netflix'], server: 'dns-tunnel' }),
    );
    expect(api.singboxRouterUpdateDNSRule).not.toHaveBeenCalled();
    expect(api.singboxRouterDeleteDNSRule).not.toHaveBeenCalled();
  });

  it('пустой агрегат → удаляет все dns-tunnel правила', async () => {
    (api.singboxRouterListRules as ReturnType<typeof vi.fn>).mockResolvedValue([
      { domain_suffix: ['y.com'], outbound: 'direct', action: 'route' },
    ]);
    (api.singboxRouterListDNSRules as ReturnType<typeof vi.fn>).mockResolvedValue([
      { rule_set: ['old'], server: 'dns-tunnel' },
    ]);
    await syncTunnelDnsRule();
    expect(api.singboxRouterDeleteDNSRule).toHaveBeenCalledWith(0, { rule_set: ['old'], server: 'dns-tunnel' });
    expect(api.singboxRouterAddDNSRule).not.toHaveBeenCalled();
    expect(api.singboxRouterUpdateDNSRule).not.toHaveBeenCalled();
  });

  it('geoip / ip_cidr rule_set не попадают в dns-tunnel (sing-box 1.14 Legacy Address Filter)', async () => {
    (api.singboxRouterListDNSServers as ReturnType<typeof vi.fn>).mockResolvedValue([
      { tag: 'dns-tunnel', type: 'udp', server: '9.9.9.9', detour: 'wg-nl' },
    ]);
    (api.singboxRouterListRules as ReturnType<typeof vi.fn>).mockResolvedValue([
      { rule_set: ['geosite-google', 'geoip-google-v4'], outbound: 'wg-nl', action: 'route' },
      { rule_set: ['google-ip'], outbound: 'wg-nl', action: 'route' },
      {
        rule_set: ['custom-ips'],
        outbound: 'wg-nl',
        action: 'route',
      },
    ]);
    (api.singboxRouterListRuleSets as ReturnType<typeof vi.fn>).mockResolvedValue([
      { tag: 'geosite-google', type: 'remote', url: 'https://example.com/geosite-google.srs' },
      { tag: 'geoip-google-v4', type: 'inline', rules: [{ ip_cidr: ['8.8.8.0/24'] }] },
      {
        tag: 'google-ip',
        type: 'remote',
        url: 'http://127.0.0.1/api/singbox/router/rulesets/dat-srs?kind=geoip&tag=GOOGLE',
      },
      { tag: 'custom-ips', type: 'inline', rules: [{ ip_cidr: ['1.2.3.0/24'] }] },
    ]);
    (api.singboxRouterListDNSRules as ReturnType<typeof vi.fn>).mockResolvedValue([]);
    await syncTunnelDnsRule();
    expect(api.singboxRouterAddDNSRule).toHaveBeenCalledWith(
      expect.objectContaining({ rule_set: ['geosite-google'], server: 'dns-tunnel' }),
    );
  });
});

describe('isDnsAddressFilterRuleSet', () => {
  it('ловит geoip-* тег, dat-srs kind=geoip и inline ip_cidr', () => {
    expect(isDnsAddressFilterRuleSet('geoip-google-v4')).toBe(true);
    expect(
      isDnsAddressFilterRuleSet('google-ip', [
        {
          tag: 'google-ip',
          type: 'remote',
          url: 'http://x/dat-srs?kind=geoip&tag=GOOGLE',
        },
      ]),
    ).toBe(true);
    expect(
      isDnsAddressFilterRuleSet('custom-1', [
        { tag: 'custom-1', type: 'inline', rules: [{ ip_cidr: ['10.0.0.0/8'] }] },
      ]),
    ).toBe(true);
    expect(
      isDnsAddressFilterRuleSet('geosite-google', [
        { tag: 'geosite-google', type: 'remote', url: 'https://x/geosite-google.srs' },
      ]),
    ).toBe(false);
    expect(
      isDnsAddressFilterRuleSet('cat-ru', [
        { tag: 'cat-ru', type: 'remote', url: 'https://raw.githubusercontent.com/owner/geoip-geosite/main/cat-ru.srs' },
      ]),
    ).toBe(false);
    expect(
      isDnsAddressFilterRuleSet('category-ru', [
        { tag: 'category-ru', type: 'remote', url: 'https://example.com/geoip/category-ru.srs' },
      ]),
    ).toBe(false);
    expect(
      isDnsAddressFilterRuleSet('category-ru', [
        { tag: 'category-ru', type: 'remote', url: 'http://x/dat-srs?kind=geosite&tag=category-ru' },
      ]),
    ).toBe(false);
    expect(
      isDnsAddressFilterRuleSet('cat-ru-local', [
        { tag: 'cat-ru-local', type: 'local', path: '/opt/etc/sing-box/geoip-sets/cat-ru.srs' },
      ]),
    ).toBe(false);
    expect(
      isDnsAddressFilterRuleSet('local-geoip', [
        { tag: 'local-geoip', type: 'local', path: '/opt/etc/sing-box/rulesets/geoip-ru.srs' },
      ]),
    ).toBe(true);
    expect(
      isDnsAddressFilterRuleSet('mixed-set', [
        { tag: 'mixed-set', type: 'inline', rules: [{ domain_suffix: ['example.com'], ip_cidr: ['10.0.0.0/8'] }] },
      ]),
    ).toBe(false);
  });
});

describe('ensureTunnelDnsInfra', () => {
  beforeEach(() => vi.clearAllMocks());

  it('создаёт dns-direct + dns-tunnel(detour) + final=dns-direct', async () => {
    (api.singboxRouterListDNSServers as ReturnType<typeof vi.fn>).mockResolvedValue([]);
    (api.singboxRouterGetDNSGlobals as ReturnType<typeof vi.fn>).mockResolvedValue({ final: '', strategy: 'ipv4_only' });
    await ensureTunnelDnsInfra('wg-nl');
    expect(api.singboxRouterAddDNSServer).toHaveBeenCalledWith(expect.objectContaining({ tag: 'dns-direct', server: '77.88.8.8' }));
    expect(api.singboxRouterAddDNSServer).toHaveBeenCalledWith(expect.objectContaining({ tag: 'dns-tunnel', server: '9.9.9.9', detour: 'wg-nl' }));
    expect(api.singboxRouterPutDNSGlobals).toHaveBeenCalledWith(expect.objectContaining({ final: 'dns-direct', strategy: 'ipv4_only' }));
  });

  it('по умолчанию strategy=prefer_ipv4, когда стратегия не задана', async () => {
    (api.singboxRouterListDNSServers as ReturnType<typeof vi.fn>).mockResolvedValue([]);
    (api.singboxRouterGetDNSGlobals as ReturnType<typeof vi.fn>).mockResolvedValue({ final: '', strategy: '' });
    await ensureTunnelDnsInfra('wg-nl');
    expect(api.singboxRouterPutDNSGlobals).toHaveBeenCalledWith(expect.objectContaining({ final: 'dns-direct', strategy: 'prefer_ipv4' }));
  });

  it('не трогает server существующего dns-tunnel, только detour', async () => {
    (api.singboxRouterListDNSServers as ReturnType<typeof vi.fn>).mockResolvedValue([
      { tag: 'dns-direct', type: 'udp', server: '1.1.1.1' },
      { tag: 'dns-tunnel', type: 'https', server: '8.8.8.8', server_port: 443, path: '/dns-query', tls: { server_name: 'dns.google' }, detour: 'wg-old' },
    ]);
    (api.singboxRouterGetDNSGlobals as ReturnType<typeof vi.fn>).mockResolvedValue({ final: 'dns-direct', strategy: 'ipv4_only' });
    await ensureTunnelDnsInfra('wg-nl');
    expect(api.singboxRouterAddDNSServer).not.toHaveBeenCalled();
    expect(api.singboxRouterUpdateDNSServer).toHaveBeenCalledWith('dns-tunnel', {
      tag: 'dns-tunnel',
      type: 'https',
      server: '8.8.8.8',
      server_port: 443,
      path: '/dns-query',
      tls: { server_name: 'dns.google' },
      detour: 'wg-nl',
    });
  });

  it('detour уже верный — записи вообще нет', async () => {
    (api.singboxRouterListDNSServers as ReturnType<typeof vi.fn>).mockResolvedValue([
      { tag: 'dns-direct', type: 'udp', server: '77.88.8.8' },
      { tag: 'dns-tunnel', type: 'udp', server: '1.1.1.1', detour: 'wg-nl' },
    ]);
    (api.singboxRouterGetDNSGlobals as ReturnType<typeof vi.fn>).mockResolvedValue({ final: 'dns-direct', strategy: 'ipv4_only' });
    await ensureTunnelDnsInfra('wg-nl');
    expect(api.singboxRouterUpdateDNSServer).not.toHaveBeenCalled();
    expect(api.singboxRouterAddDNSServer).not.toHaveBeenCalled();
  });

  it('не перебивает dns.final, если он указывает на существующий сервер', async () => {
    (api.singboxRouterListDNSServers as ReturnType<typeof vi.fn>).mockResolvedValue([
      { tag: 'dns-direct', type: 'udp', server: '77.88.8.8' },
      { tag: 'dns-tunnel', type: 'udp', server: '9.9.9.9', detour: 'wg-nl' },
      { tag: 'dns-doh', type: 'https', server: '1.1.1.1' },
    ]);
    (api.singboxRouterGetDNSGlobals as ReturnType<typeof vi.fn>).mockResolvedValue({ final: 'dns-doh', strategy: 'ipv4_only' });
    await ensureTunnelDnsInfra('wg-nl');
    expect(api.singboxRouterPutDNSGlobals).not.toHaveBeenCalled();
  });

  it('чинит dns.final, если он указывает на удалённый сервер', async () => {
    (api.singboxRouterListDNSServers as ReturnType<typeof vi.fn>).mockResolvedValue([
      { tag: 'dns-direct', type: 'udp', server: '77.88.8.8' },
      { tag: 'dns-tunnel', type: 'udp', server: '9.9.9.9', detour: 'wg-nl' },
    ]);
    (api.singboxRouterGetDNSGlobals as ReturnType<typeof vi.fn>).mockResolvedValue({ final: 'dns-gone', strategy: 'ipv4_only' });
    await ensureTunnelDnsInfra('wg-nl');
    expect(api.singboxRouterPutDNSGlobals).toHaveBeenCalledWith({ final: 'dns-direct', strategy: 'ipv4_only' });
  });
});

describe('ensureLanNamesRule', () => {
  const LAN_RULE = { domain_regex: ['^[^.]+$'], server: 'dns-local' };

  beforeEach(() => vi.clearAllMocks());

  it('пусто → dns-local + правило LAN-имён первым в цепочке', async () => {
    (api.singboxRouterListDNSServers as ReturnType<typeof vi.fn>).mockResolvedValue([]);
    (api.singboxRouterListDNSRules as ReturnType<typeof vi.fn>)
      .mockResolvedValueOnce([{ domain_suffix: ['x.com'], server: 'dns-tunnel' }])
      .mockResolvedValueOnce([{ domain_suffix: ['x.com'], server: 'dns-tunnel' }, LAN_RULE]);
    expect(await ensureLanNamesRule()).toBe('created');
    expect(api.singboxRouterAddDNSServer).toHaveBeenCalledWith({ tag: 'dns-local', type: 'local', server: '' });
    expect(api.singboxRouterAddDNSRule).toHaveBeenCalledWith(LAN_RULE);
    expect(api.singboxRouterMoveDNSRule).toHaveBeenCalledWith(1, 0, LAN_RULE);
  });

  it('повторный вызов — no-op (сервер и правило уже есть)', async () => {
    (api.singboxRouterListDNSServers as ReturnType<typeof vi.fn>).mockResolvedValue([
      { tag: 'dns-local', type: 'local', server: '' },
    ]);
    (api.singboxRouterListDNSRules as ReturnType<typeof vi.fn>).mockResolvedValue([LAN_RULE]);
    expect(await ensureLanNamesRule()).toBe('noop');
    expect(api.singboxRouterAddDNSServer).not.toHaveBeenCalled();
    expect(api.singboxRouterAddDNSRule).not.toHaveBeenCalled();
    expect(api.singboxRouterMoveDNSRule).not.toHaveBeenCalled();
  });

  it('активный пресет: двигаем СВОЁ правило, а не managed-хвост цепочки', async () => {
    (api.singboxRouterListDNSServers as ReturnType<typeof vi.fn>).mockResolvedValue([
      { tag: 'dns-local', type: 'local', server: '' },
    ]);
    (api.singboxRouterListDNSRules as ReturnType<typeof vi.fn>)
      .mockResolvedValueOnce([{ domain_suffix: ['x.com'], server: 'dns-tunnel' }, { tag: 'awgm-dns-probe', server: 'dns-direct' }])
      // ensure-хук пересобрал цепочку в конец: наше правило — предпоследнее.
      .mockResolvedValueOnce([
        { domain_suffix: ['x.com'], server: 'dns-tunnel' },
        LAN_RULE,
        { tag: 'awgm-dns-probe', server: 'dns-direct' },
      ]);
    await ensureLanNamesRule();
    expect(api.singboxRouterMoveDNSRule).toHaveBeenCalledWith(1, 0, LAN_RULE);
  });
});

describe('removeLanNamesRule', () => {
  const LAN_RULE = { domain_regex: ['^[^.]+$'], server: 'dns-local' };

  beforeEach(() => vi.clearAllMocks());

  it('удаляет только LAN-правило, сервер dns-local не трогает', async () => {
    (api.singboxRouterListDNSRules as ReturnType<typeof vi.fn>).mockResolvedValue([
      { domain_suffix: ['x.com'], server: 'dns-tunnel' },
      LAN_RULE,
    ]);
    await removeLanNamesRule();
    expect(api.singboxRouterDeleteDNSRule).toHaveBeenCalledTimes(1);
    expect(api.singboxRouterDeleteDNSRule).toHaveBeenCalledWith(1, LAN_RULE);
  });

  it('правила нет — no-op', async () => {
    (api.singboxRouterListDNSRules as ReturnType<typeof vi.fn>).mockResolvedValue([
      { domain_suffix: ['x.com'], server: 'dns-tunnel' },
    ]);
    await removeLanNamesRule();
    expect(api.singboxRouterDeleteDNSRule).not.toHaveBeenCalled();
  });

  it('дубликаты удаляются с конца — индексы не съезжают', async () => {
    (api.singboxRouterListDNSRules as ReturnType<typeof vi.fn>).mockResolvedValue([
      LAN_RULE,
      { domain_suffix: ['x.com'], server: 'dns-tunnel' },
      LAN_RULE,
    ]);
    await removeLanNamesRule();
    expect((api.singboxRouterDeleteDNSRule as ReturnType<typeof vi.fn>).mock.calls).toEqual([[2, LAN_RULE], [0, LAN_RULE]]);
  });
});
