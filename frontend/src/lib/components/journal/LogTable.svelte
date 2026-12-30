<!-- Записи журнала: на узком экране время, важность и источник — строкой над текстом. `dots` — важность точкой,
     без шапки. Показывается порциями. -->
<script lang="ts">
	import { Badge, Button, StatusDot } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { formatLogTime } from '$lib/utils/format';
	import type { LogRow, LogTone } from './logRows';

	let { rows, dots = false }: { rows: LogRow[]; dots?: boolean } = $props();

	/** Строк за раз: тысячи строк таблицы телефон рисует секунды. */
	const PAGE = 200;
	const DOTS = { ok: 'success', warn: 'warning', err: 'error', muted: 'muted' } as const;

	let limit = $state(PAGE);
	const badge = (tone: LogTone) => (tone === 'muted' ? 'ok' : tone);
</script>

<table class="kv-table journal" class:dots>
	{#if !dots}
		<thead>
			<tr>
				<th>{m.logs_col_time()}</th>
				<th>{m.logs_level()}</th>
				<th>{m.logs_source()}</th>
				<th>{m.logs_col_text()}</th>
			</tr>
		</thead>
	{/if}
	<tbody>
		{#each rows.slice(0, limit) as row (row.key)}
			<tr>
				<td class="time">{formatLogTime(row.at)}</td>
				<td class="level">
					{#if dots}
						<StatusDot variant={DOTS[row.tone]} ariaLabel={row.levelLabel} />
					{:else}
						<Badge state={badge(row.tone)}>{row.levelLabel}</Badge>
					{/if}
				</td>
				<td class="source">{row.sourceLabel}</td>
				<td class="text">
					{row.text}
					{#if row.note}<span class="kv-muted">·&nbsp;{row.note}</span>{/if}
				</td>
			</tr>
		{/each}
	</tbody>
</table>
{#if rows.length > limit}
	<div class="kv-links"><Button variant="link" onclick={() => (limit += PAGE)}>{m.common_show_more()}</Button></div>
{/if}

<style>
	.time {
		white-space: nowrap;
		font-variant-numeric: tabular-nums;
	}

	.text {
		width: 100%;
		overflow-wrap: anywhere;
	}

	.dots .time,
	.dots .source {
		color: var(--color-text-muted);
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
