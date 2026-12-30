<script lang="ts">
	// Содержимое ячейки имени; сама <td class="col-name"> — в TunnelRow.
	import { Copy, Lock } from 'lucide-svelte';
	import { m } from '$lib/i18n';
	import { copyNotify } from '$lib/utils/copyNotify';
	import { glueUnits } from '$lib/utils/format';
	import { Badge } from '$lib/components/ui';
	import WarpAutopilotBadge from '../WarpAutopilotBadge.svelte';
	import type { TunnelRowView } from './types';

	let { row }: { row: TunnelRowView } = $props();
</script>

{#if row.locked}
	<span class="lock" title={m.tunnels_lock_on_toast()}><Lock size={13} aria-hidden="true" /></span>
{/if}
{#if row.activity}
	{@const label = row.activity === 'online' ? m.tunnels_activity_online() : m.tunnels_activity_offline()}
	<span class="activity activity-{row.activity}" role="img" aria-label={label} title={label}></span>
{/if}
{#if row.href}
	<a class="name-link" href={row.href}>{row.name}</a>
{:else if row.onopen}
	<button type="button" class="name-link" onclick={row.onopen}>{row.name}</button>
{:else}
	<span class="name-text">{row.name}</span>
{/if}
{#if row.copy}
	{@const value = row.copy}
	<button
		type="button"
		class="copy-btn hit-area"
		aria-label="{m.common_copy()}: {row.name}"
		title={m.common_copy()}
		onclick={() => copyNotify(value)}
	>
		<Copy size={12} aria-hidden="true" />
	</button>
{/if}
{#if row.notDefaultRoute}
	<span class="name-badge">
		<Badge variant="muted" size="xs" title={m.tunnels_default_route_badge_title()}>{m.tunnels_default_route_badge()}</Badge>
	</span>
{/if}
{#if row.warpAutopilot}
	<span class="name-badge"><WarpAutopilotBadge autopilot={row.warpAutopilot} /></span>
{/if}
{#if row.sub}
	<span class="name-sub">{glueUnits(row.sub)}</span>
{/if}

<style>
	.name-link {
		padding: 0;
		border: 0;
		background: none;
		font: inherit;
		font-weight: 500;
		color: var(--color-accent);
		cursor: pointer;
		text-align: left;
	}

	.name-text {
		font-weight: 500;
	}

	/* Отступ до значка — у имени: значок, ушедший на свою строку, стоит вровень с именем. */
	.name-link:not(:last-child),
	.name-text:not(:last-child) {
		margin-right: 6px;
	}

	.name-badge {
		vertical-align: middle;
	}

	.lock {
		display: inline-flex;
		margin-right: 4px;
		vertical-align: middle;
		color: var(--color-warning);
	}

	.copy-btn {
		display: inline-flex;
		margin-left: 6px;
		padding: 2px;
		border: 0;
		background: none;
		color: var(--color-text-muted);
		cursor: pointer;
		vertical-align: middle;
	}

	.activity {
		display: inline-block;
		width: 8px;
		height: 8px;
		margin-right: 6px;
		border-radius: 50%;
		vertical-align: middle;
		background: var(--color-text-muted);
	}

	.activity-online {
		background: var(--color-success);
	}

	.name-sub {
		display: block;
		font-size: 12px;
		color: var(--color-text-muted);
	}

	/* 760 — как у TunnelRow: там имя становится flex-строкой. */
	@container (max-width: 760px) {
		/* Ячейка имени здесь — flex-строка: без переноса строка под именем отбирала бы у него ширину. */
		:global(td.col-name:has(> .name-sub)) {
			flex-wrap: wrap;
		}

		.name-sub {
			flex-basis: 100%;
			white-space: normal;
		}

		.activity {
			flex: none;
		}

		.copy-btn {
			flex: none;
		}

		.name-link,
		.name-text {
			min-width: 0;
			max-width: 100%;
			overflow: hidden;
			text-overflow: ellipsis;
			white-space: nowrap;
			vertical-align: middle;
		}
	}
</style>
