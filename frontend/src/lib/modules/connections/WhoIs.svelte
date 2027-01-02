<!-- Строка адреса назначения и «Кто это» у внешнего адреса. Запрос уходит только по нажатию. -->
<script lang="ts">
	import { Button, KvRow } from '$lib/components/ui';
	import { ApiError } from '$lib/api/core';
	import { countryName } from '$lib/components/routing/proxy/country';
	import { locale, m } from '$lib/i18n';
	import { failure } from '$lib/utils/failure';
	import { whois, type Row, type Whois } from './api';
	import { hostPort } from './view';

	let { row }: { row: Row } = $props();

	let found = $state.raw<Whois | null>(null);
	let busy = $state(false);
	let error = $state.raw<unknown>(null);

	const rows = $derived(
		[
			[m.m_connections_whois_name(), found?.name],
			[m.m_connections_whois_owner(), found?.owner],
			[m.m_connections_whois_country(), found?.country && countryName(found.country, locale.current)],
			[m.m_connections_whois_net(), found?.net],
		].filter((x): x is [string, string] => !!x[1]),
	);

	const reason = (e: unknown) =>
		e instanceof ApiError && e.code === 'connections.whois_unavailable' ? m.m_connections_whois_unavailable() : failure(e).reason;

	async function ask() {
		busy = true;
		error = null;
		try {
			found = await whois(row.dst);
		} catch (e) {
			error = e;
		} finally {
			busy = false;
		}
	}
</script>

<KvRow label={m.m_connections_destination()}>
	<span class="kv-mono">{hostPort(row.dst, row.dstPort)}</span>
	{#if row.public && !found && !busy && !error}
		<Button variant="link" onclick={ask}>{m.m_connections_whois()}</Button>
		<span class="warn kv-muted">{m.m_connections_whois_warn()}</span>
	{/if}
</KvRow>
{#if busy}
	<KvRow label={m.m_connections_whois()}><span class="kv-muted" role="status">{m.m_connections_whois_busy()}</span></KvRow>
{:else if error}
	<KvRow label={m.m_connections_whois()}>
		{m.m_connections_whois_failed({ reason: reason(error) })}
		<Button variant="link" onclick={ask}>{m.common_retry()}</Button>
	</KvRow>
{:else if found}
	{#each rows as [label, value] (label)}
		<KvRow {label} {value} />
	{:else}
		<KvRow label={m.m_connections_whois()} value={m.m_connections_whois_none()} />
	{/each}
{/if}

<style>
	.warn {
		display: block;
		margin-bottom: 6px;
		font-size: 13px;
	}
</style>
