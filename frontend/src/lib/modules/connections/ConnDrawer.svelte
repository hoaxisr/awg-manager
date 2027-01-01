<!-- Подробности соединения. «Правило DNS» и «Группа» видны, только когда известны. -->
<script lang="ts">
	import { Badge, Button, KvRow, SideDrawer } from '$lib/components/ui';
	import { locale, m } from '$lib/i18n';
	import { copyNotify } from '$lib/utils/copyNotify';
	import { formatBytes, glueUnits } from '$lib/utils/format';
	import type { Route, Row } from './api';
	import ProtoBadge from './ProtoBadge.svelte';
	import StateBadge from './StateBadge.svelte';
	import { connKey, hostPort, killable, routeName, routeSub } from './view';

	interface Props {
		row: Row;
		route?: Route;
		busy: Set<string>;
		onclose: () => void;
		onkill: () => void;
		onclient: () => void;
	}

	let { row, route, busy, onclose, onkill, onclient }: Props = $props();

	const family = $derived(row.dst.startsWith('64:ff9b::') ? 'NAT64' : row.dst.includes(':') ? 'IPv6' : 'IPv4');
	const way = $derived(route ? [routeSub(route), route.iface].filter(Boolean).join(', ') : '');
</script>

<SideDrawer open title={m.m_connections_one()} onClose={onclose}>
	<div class="badges">
		<ProtoBadge proto={row.proto} />
		<StateBadge state={row.state} />
		<Badge>{family}</Badge>
	</div>
	<div class="kv-section">
		{#if row.client}<KvRow label={m.m_connections_device()} value={row.client.name} />{/if}
		<KvRow label={m.m_connections_source()}><span class="kv-mono">{hostPort(row.src, row.srcPort)}</span></KvRow>
		<KvRow label={m.m_connections_destination()}><span class="kv-mono">{hostPort(row.dst, row.dstPort)}</span></KvRow>
		{#if row.host}
			<KvRow label={m.m_connections_host()}>
				{row.host}
				<Button variant="link" onclick={() => copyNotify(row.host!)}>{m.common_copy()}</Button>
			</KvRow>
		{/if}
		{#if row.rules?.length}<KvRow label={m.m_connections_rule()} value={row.rules.map((r) => r.group).join(', ')} />{/if}
		{#if row.engineGroup}
			<KvRow label={m.m_connections_group()}>{row.engineGroup} <span class="kv-muted">· FIRC</span></KvRow>
		{/if}
		<KvRow label={m.m_connections_route()}>
			{route ? routeName(route) : row.route}
			{#if way}<span class="kv-muted">· {way}</span>{/if}
		</KvRow>
		<KvRow label={m.m_connections_traffic()}>
			{glueUnits(`↓ ${formatBytes(row.bytesIn, 1)} · ↑ ${formatBytes(row.bytesOut, 1)}`)}
			<span class="kv-muted">· {m.m_connections_packets({ count: row.packets, n: row.packets.toLocaleString(locale.current) })}</span>
		</KvRow>
		{#if row.ttl !== undefined}
			<KvRow label={m.m_connections_expires()}>
				{m.m_connections_ttl({ min: Math.floor(row.ttl / 60), sec: row.ttl % 60 })}
				<span class="kv-muted">{m.m_connections_ttl_idle()}</span>
			</KvRow>
		{/if}
	</div>
	<div class="kv-links">
		<Button variant="link" onclick={onclient}>{m.m_connections_only_device()}</Button>
		{#if killable(row)}
			<Button variant="link-danger" disabled={busy.has(connKey(row))} onclick={onkill}>{m.m_connections_kill()}</Button>
		{/if}
	</div>
</SideDrawer>

<style>
	.badges {
		display: flex;
		flex-wrap: wrap;
		gap: 8px;
		margin-bottom: 12px;
	}
</style>
