import { m } from '$lib/i18n';
import type { DropdownOption } from '$lib/components/ui';
import type { ServersSnapshot } from '$lib/stores/servers';
import { isIPv4 } from '$lib/utils/cidr';
import { maskToPrefix } from '$lib/utils/network';

export type ServerPeerKind = 'managed' | 'system';

const SEP = '\0';

export function encodeServerPeerValue(
  kind: ServerPeerKind,
  serverId: string,
  pubkey: string,
): string {
  return `${kind}${SEP}${serverId}${SEP}${pubkey}`;
}

export function decodeServerPeerValue(value: string): {
  kind: ServerPeerKind;
  serverId: string;
  pubkey: string;
} {
  const [kind, serverId, pubkey] = value.split(SEP);
  return { kind: kind as ServerPeerKind, serverId, pubkey };
}

function peerLabel(pubkey: string, description: string): string {
  return description || `${pubkey.slice(0, 16)}…`;
}

/**
 * Сгруппированные dropdown-опции «сервер → пир» для анализатора.
 * serverId per-kind: managed = interfaceName, system = id.
 * Системные пиры включаются только при confAvailable === true (де-факто
 * «создан средствами awgm»); managed-пиры — всегда.
 */
export function buildServerPeerDropdownOptions(
  snap: ServersSnapshot | null,
): DropdownOption[] {
  if (!snap) return [];
  const opts: DropdownOption[] = [];

  for (const s of snap.managed ?? []) {
    const group = `Managed · ${s.description || s.interfaceName}`;
    for (const p of s.peers ?? []) {
      opts.push({
        value: encodeServerPeerValue('managed', s.interfaceName, p.publicKey),
        label: peerLabel(p.publicKey, p.description),
        group,
      });
    }
  }

  for (const s of snap.servers ?? []) {
    const group = m.server_peer_system_group({ name: s.description || s.interfaceName });
    for (const p of s.peers ?? []) {
      if (p.confAvailable !== true) continue;
      opts.push({
        value: encodeServerPeerValue('system', s.id, p.publicKey),
        label: peerLabel(p.publicKey, p.description),
        group,
      });
    }
  }

	return opts;
}

export const hostIP = (raw: string) => raw.replace(/\/\d+$/, '');

/** Срезает только host-маску /32. Прочие маски и голый ip не трогает. */
export function stripHostMask(ip: string): string {
	return ip.endsWith('/32') ? ip.slice(0, -'/32'.length) : ip;
}

/**
 * Tunnel IP системного пира (CIDR): из записи (`tunnelIP`) у своих; эвристика
 * «первый /32 в allowedIPs» — только у чужих. С сетями за клиентом (#713) в
 * allowedIPs больше одного кандидата, угадывать нельзя.
 */
export function systemPeerTunnelIP(p: { tunnelIP?: string; allowedIPs?: string[] }): string {
	if (p.tunnelIP) return p.tunnelIP;
	const raw = p.allowedIPs?.find((ip) => ip.includes('/32')) || p.allowedIPs?.[0] || '';
	if (!raw) return '';
	return raw.includes('/') ? raw : `${raw}/32`;
}

/**
 * Следующий свободный /32 в подсети сервера по её маске — то же правило, что
 * peerip.NextFree на бэкенде: со второго адреса, первый — последним.
 */
export function suggestNextPeerIP(address: string, mask: string, usedIPs: string[]): string {
	const prefix = Number(maskToPrefix(mask));
	if (!isIPv4(address) || mask === '' || !(prefix >= 0 && prefix <= 32)) return '';
	const size = 2 ** (32 - prefix);
	const host = address.split('.').reduce((n, octet) => n * 256 + Number(octet), 0);
	const network = Math.floor(host / size) * size;
	// У /31 и /32 адресов сети и широковещательного нет.
	const edge = prefix < 31 ? 1 : 0;
	const first = network + edge;
	const last = network + size - 1 - edge;
	const used = new Set([address, ...usedIPs]);
	const free = (n: number) => {
		const ip = [24, 16, 8, 0].map((shift) => Math.floor(n / 2 ** shift) % 256).join('.');
		return used.has(ip) ? '' : `${ip}/32`;
	};
	for (let n = first + 1; n <= last; n++) {
		const ip = free(n);
		if (ip) return ip;
	}
	return free(first);
}
