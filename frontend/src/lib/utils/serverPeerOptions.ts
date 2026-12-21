import { m } from '$lib/i18n';
import type { DropdownOption } from '$lib/components/ui';
import type { ServersSnapshot } from '$lib/stores/servers';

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

/** Следующий свободный /32 в /24 сервера. */
export function suggestNextPeerIP(address: string, usedIPs: string[]): string {
	const parts = address.split('.');
	if (parts.length !== 4) return '';
	const base = parts.slice(0, 3).join('.');
	const used = new Set([address, ...usedIPs]);
	for (let i = 2; i < 255; i++) {
		const candidate = `${base}.${i}`;
		if (!used.has(candidate)) return `${candidate}/32`;
	}
	return '';
}
