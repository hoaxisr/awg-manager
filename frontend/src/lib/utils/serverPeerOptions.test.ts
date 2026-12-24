import { describe, it, expect } from 'vitest';
import {
  stripHostMask,
  encodeServerPeerValue,
  decodeServerPeerValue,
  buildServerPeerDropdownOptions,
  suggestNextPeerIP,
  systemPeerTunnelIP,
} from './serverPeerOptions';
import type { ServersSnapshot } from '$lib/stores/servers';
import type { ManagedServer, WireguardServer } from '$lib/types';

function snap(over: Partial<ServersSnapshot> = {}): ServersSnapshot {
  return { servers: [], managed: [], managedStats: {}, ...over };
}

// Фикстуры покрывают только поля, которые читает buildServerPeerDropdownOptions
// (id/interfaceName/description/peers); один явный каст в фабрике вместо
// рассыпанных as any.
function sysServer(p: {
  id: string;
  interfaceName: string;
  description: string;
  peers: Array<{ publicKey: string; description: string; confAvailable?: boolean }>;
}): WireguardServer {
  return p as unknown as WireguardServer;
}

function mngServer(p: {
  interfaceName: string;
  description: string;
  peers: Array<{ publicKey: string; description: string }>;
}): ManagedServer {
  return p as unknown as ManagedServer;
}

describe('serverPeerOptions value codec', () => {
  it('round-trips kind/serverId/pubkey', () => {
    const v = encodeServerPeerValue('system', 'wg-id-1', 'PUBKEYAAA');
    expect(decodeServerPeerValue(v)).toEqual({
      kind: 'system',
      serverId: 'wg-id-1',
      pubkey: 'PUBKEYAAA',
    });
  });
});

describe('buildServerPeerDropdownOptions', () => {
  it('null/empty snapshot → empty list', () => {
    expect(buildServerPeerDropdownOptions(null)).toEqual([]);
    expect(buildServerPeerDropdownOptions(snap())).toEqual([]);
  });

  it('filters system peers by confAvailable, keeps managed peers always', () => {
    const s = snap({
      servers: [
        sysServer({
          id: 'sys1',
          interfaceName: 'Wireguard0',
          description: 'Sys',
          peers: [
            { publicKey: 'SYS_OK', description: 'ok', confAvailable: true },
            { publicKey: 'SYS_NO', description: 'no', confAvailable: false },
            { publicKey: 'SYS_UNDEF', description: 'undef' },
          ],
        }),
      ],
      managed: [
        mngServer({
          interfaceName: 'awg-mng0',
          description: 'Mng',
          peers: [{ publicKey: 'MNG1', description: 'm1' }],
        }),
      ],
    });

    const opts = buildServerPeerDropdownOptions(s);
    const values = opts.map((o) => o.value);

    // system: only confAvailable === true
    expect(values).toContain(encodeServerPeerValue('system', 'sys1', 'SYS_OK'));
    expect(values).not.toContain(encodeServerPeerValue('system', 'sys1', 'SYS_NO'));
    expect(values).not.toContain(encodeServerPeerValue('system', 'sys1', 'SYS_UNDEF'));
    // managed: always (serverId = interfaceName)
    expect(values).toContain(encodeServerPeerValue('managed', 'awg-mng0', 'MNG1'));
  });

  it('pins per-kind serverId source: system uses id, not interfaceName', () => {
    // The documented 404-blocker: system must encode WireguardServer.id
    // ('sys1'), NOT interfaceName ('Wireguard0'). Fixture gives distinct
    // values so a swap is caught here, not only at runtime.
    const s = snap({
      servers: [
        sysServer({
          id: 'sys1',
          interfaceName: 'Wireguard0',
          description: 'Sys',
          peers: [{ publicKey: 'SYS_OK', description: 'ok', confAvailable: true }],
        }),
      ],
    });
    const opt = buildServerPeerDropdownOptions(s)[0];
    expect(decodeServerPeerValue(opt.value).serverId).toBe('sys1');
  });
});

describe('suggestNextPeerIP', () => {
  it('отдаёт следующий свободный /32 в подсети сервера', () => {
    expect(suggestNextPeerIP('10.7.0.1', '255.255.255.0', ['10.7.0.2'])).toBe('10.7.0.3/32');
    expect(suggestNextPeerIP('10.7.0.17', '255.255.255.240', [])).toBe('10.7.0.18/32');
    expect(suggestNextPeerIP('10.7.0.17', '30', ['10.7.0.18'])).toBe('');
    expect(suggestNextPeerIP('10.7.0.2', '30', [])).toBe('10.7.0.1/32');
    expect(suggestNextPeerIP('fd00::1', '255.255.255.0', [])).toBe('');
  });

  it('у /16 идёт дальше последнего октета', () => {
    const used = Array.from({ length: 254 }, (_, i) => `10.7.0.${i + 2}`);
    expect(suggestNextPeerIP('10.7.0.1', '255.255.0.0', used)).toBe('10.7.1.0/32');
  });
});

describe('systemPeerTunnelIP', () => {
	it('запись важнее эвристики по allowedIPs', () => {
		expect(
			systemPeerTunnelIP({ tunnelIP: '10.9.0.2/32', allowedIPs: ['192.168.77.1/32', '10.9.0.2/32'] })
		).toBe('10.9.0.2/32');
	});
	it('без записи — первый /32, иначе первый элемент с /32 по умолчанию', () => {
		expect(systemPeerTunnelIP({ allowedIPs: ['192.168.77.0/24', '10.9.0.3/32'] })).toBe(
			'10.9.0.3/32'
		);
		expect(systemPeerTunnelIP({ allowedIPs: ['10.9.0.4'] })).toBe('10.9.0.4/32');
		expect(systemPeerTunnelIP({})).toBe('');
	});
});

describe('stripHostMask', () => {
	it('срезает только /32', () => {
		expect(stripHostMask('10.20.0.2/32')).toBe('10.20.0.2');
	});
	it('не трогает прочие маски и голый ip', () => {
		expect(stripHostMask('10.20.0.0/24')).toBe('10.20.0.0/24');
		expect(stripHostMask('10.20.0.2')).toBe('10.20.0.2');
	});
});
