<!-- Записи журнала: на узком экране время, важность и источник — строкой над текстом. -->
<script lang="ts">
	import type { LogLevel } from '$lib/api/logs';
	import { Badge } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { formatLogTime } from '$lib/utils/format';
	import type { JournalRow } from './journal';

	let { rows }: { rows: JournalRow[] } = $props();

	const LEVELS: Record<LogLevel, { state: 'ok' | 'warn' | 'err'; label: () => string }> = {
		I: { state: 'ok', label: m.logs_info },
		W: { state: 'warn', label: m.logs_warn },
		E: { state: 'err', label: m.logs_error },
	};
</script>

<table class="kv-table journal">
	<thead>
		<tr>
			<th>{m.logs_col_time()}</th>
			<th>{m.logs_level()}</th>
			<th>{m.logs_source()}</th>
			<th>{m.logs_col_text()}</th>
		</tr>
	</thead>
	<tbody>
		{#each rows as { entry, sourceLabel, text } (entry.id)}
			<tr>
				<td class="time">{formatLogTime(entry.at)}</td>
				<td><Badge state={LEVELS[entry.level].state}>{LEVELS[entry.level].label()}</Badge></td>
				<td class="source">{sourceLabel}</td>
				<td class="text">
					{text}
					{#if entry.count > 1}
						<span class="kv-muted">·&nbsp;{m.logs_repeated({ count: entry.count - 1, time: formatLogTime(entry.lastAt) })}</span>
					{/if}
				</td>
			</tr>
		{/each}
	</tbody>
</table>

<style>
	.time {
		white-space: nowrap;
		font-variant-numeric: tabular-nums;
	}

	.text {
		width: 100%;
		overflow-wrap: anywhere;
	}

	/* Та же граница, на которой .kv-table складывается в блоки. */
	@media (min-width: 761px) {
		.journal td {
			vertical-align: baseline;
		}

		.source {
			min-width: 120px;
		}
	}

	@media (max-width: 760px) {
		.journal tbody tr {
			display: flex;
			flex-wrap: wrap;
			gap: 4px 10px;
		}

		.text {
			flex-basis: 100%;
		}
	}
</style>
