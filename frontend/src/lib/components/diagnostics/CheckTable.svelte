<!-- Проверки одной группы: на узком экране — блоками. -->
<script lang="ts">
	import type { CheckState, DiagCheck } from '$lib/api/diagnostics';
	import { Badge } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import { result, title } from './words';

	let { checks }: { checks: DiagCheck[] } = $props();

	const STATES: Record<CheckState, { state: 'ok' | 'warn' | 'err' | 'off'; label: () => string }> = {
		ok: { state: 'ok', label: m.diag_ok },
		warn: { state: 'warn', label: m.diag_warn },
		fail: { state: 'err', label: m.diag_fail },
		skipped: { state: 'off', label: m.diag_skipped },
	};
</script>

<table class="kv-table checks">
	<thead>
		<tr>
			<th>{m.diag_col_check()}</th>
			<th>{m.diag_col_state()}</th>
			<th>{m.diag_col_result()}</th>
		</tr>
	</thead>
	<tbody>
		{#each checks as check (check.id)}
			<tr>
				<td class="name">{title(check)}</td>
				<td><Badge state={STATES[check.state].state}>{STATES[check.state].label()}</Badge></td>
				<td class="result">{result(check)}</td>
			</tr>
		{/each}
	</tbody>
</table>

<style>
	.result {
		width: 100%;
		overflow-wrap: anywhere;
	}

	/* Та же граница, на которой .kv-table складывается в блоки. */
	@media (min-width: 761px) {
		.checks td {
			vertical-align: baseline;
		}

		/* Одной ширины у всех групп: столбцы таблиц стоят друг под другом. */
		.name {
			min-width: 220px;
		}

		.checks td:nth-child(2) {
			min-width: 140px;
		}
	}

	@media (max-width: 760px) {
		.checks tbody tr {
			display: flex;
			flex-wrap: wrap;
			align-items: center;
			gap: 4px 10px;
		}

		.name {
			flex: 1;
		}

		.result {
			flex-basis: 100%;
			color: var(--color-text-muted);
		}
	}
</style>
