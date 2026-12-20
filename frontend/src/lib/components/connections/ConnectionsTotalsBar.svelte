<script lang="ts">
	import { m } from '$lib/i18n';
	import type { ConnectionsResponse } from '$lib/types';
	import { formatBytesLocale as fmt } from '$lib/utils/format';
	import { routeColor, routeName, filterRoute } from '$lib/utils/connectionsView';
	let {
		data,
		disabled = false,
		active,
		onpick,
	}: {
		data: ConnectionsResponse;
		disabled?: boolean;
		active: string;
		onpick: (type: 'route', key: string) => void;
	} = $props();
	let scope = $derived(data.monitor?.scope);
	let routes = $derived(
		scope
			? [...scope.routes, ...(scope.other ? [{ ...scope.other, key: '@other', label: '' }] : [])]
			: (data.monitor?.routes ?? data.byTunnel),
	);
	let total = $derived(scope?.count ?? data.stats.total);
	let counted = $derived(scope ? scope.counted > 0 : data.monitor?.accounting !== false);
	let metrics = $derived([
		total === data.stats.total ? total : m.ca_of({ n: total, total: data.stats.total }),
		scope?.sources ?? data.monitor?.sources ?? '—',
		...(['bytesIn', 'bytesOut'] as const).map((k) =>
			counted ? fmt(scope?.[k] ?? routes.reduce((s, b) => s + b[k], 0)) : '—',
		),
	]);
</script>

<section class="cm-card summary" title={m.ca_help()}>
	<div class="metrics">
		{#each [m.ca_connections(), m.ca_clients(), '↓ ' + m.cm_received(), '↑ ' + m.cm_sent()] as name, i (i)}
			<div class="metric">
				<div><small>{name}</small><strong>{metrics[i]}</strong></div>
			</div>{/each}
	</div>
	{#if total > 0}
		<div class="cm-line cm-route-legend">
			{#each routes as item (item.key)}
				<button
					disabled={disabled || (!scope && item.key === '@other')}
					aria-pressed={active === (scope ? item.key : filterRoute(item.key))}
					onclick={() => onpick('route', item.key)}
					><i style:background={routeColor(item.key)}></i>{routeName(item.key, item.label)} <b>{item.count}</b>
					<small>{Math.round((item.count * 100) / total)}%</small></button
				>
			{/each}
		</div>
		{#if !scope}<small>{m.ca_all()}</small>{/if}{#if !counted}<small>{m.cm_unavailable()}</small
			>{:else if scope && scope.counted < total}<small>{m.ca_known({ n: scope.counted, total })}</small
			>{:else if !scope && data.monitor?.partial}<small>{m.cm_partial()}</small>{/if}
	{/if}
</section>

<style>
	.metrics {
		display: grid;
		grid-template-columns: repeat(4, 1fr);
		margin: 0 0 10px;
		gap: 12px;
	}
	.metric {
		display: flex;
		align-items: center;
		min-width: 0;
		overflow-wrap: anywhere;
		border-right: 1px solid var(--color-border);
		padding: 0 12px;
	}
	.metric:last-child {
		border: 0;
	}
	.metric strong {
		display: inline-block;
		margin-left: 8px;
		font-size: clamp(15px, 1.35vw, 19px);
		font-weight: 600;
		margin-top: 3px;
	}

	.cm-route-legend {
		margin-top: 7px;
		gap: 3px;
	}
	.cm-route-legend button {
		border: 0;
		white-space: normal;
		overflow-wrap: anywhere;
		padding: 3px 7px;
		min-height: 26px;
	}
	@media (max-width: 900px) {
		.metric {
			padding: 0 6px;
		}
		.metrics {
			gap: 4px;
		}
	}
	@media (max-width: 650px) {
		.metrics {
			grid-template-columns: 1fr 1fr;
			gap: 12px 0;
		}
		.metric:nth-child(even) {
			border: 0;
		}
		.cm-route-legend button {
			font-size: 11px;
			padding: 2px 4px;
		}
	}
</style>
