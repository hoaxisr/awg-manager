<!-- Установленные компоненты: версия и обновление, состояние, место. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { LoadingSpinner } from '$lib/components/layout';
	import { Button, StatusDot } from '$lib/components/ui';
	import { DOT } from '$lib/components/ui/tones';
	import { formatBytes } from '$lib/utils/format';
	import ComponentNotes from './ComponentNotes.svelte';
	import VersionBlock from './VersionBlock.svelte';
	import type { TableRow } from './view';

	interface Props {
		rows: TableRow[];
		/** Обновить сейчас нельзя: идёт операция или прежний запрос. */
		locked: boolean;
		/** Открыть окно причины. */
		onopen: (name: string) => void;
		onupdate: (name: string) => void;
	}

	let { rows, locked, onopen, onupdate }: Props = $props();

	const uid = $props.id();
	const updating = $derived(rows.some((r) => r.version.update));
	/** Чьё «Что нового» раскрыто. */
	let noted = $state<string | null>(null);
</script>

<table class="kv-table components">
	<thead>
		<tr>
			<th>{m.components_col_name()}</th>
			<th>{m.components_third_version()}</th>
			<th>{m.components_col_state()}</th>
			<th>{m.components_col_size()}</th>
			{#if updating}<th></th>{/if}
		</tr>
	</thead>
	<tbody>
		{#each rows as row (row.name)}
			{@const { now, next, update, size, notes, block } = row.version}
			{@const open = noted === row.name && notes.length > 0}
			<tr class:open>
				<td class="name">
					{#if row.href}<a class="kv-link" href={row.href}>{row.title}</a>{:else}{row.title}{/if}
					{#if row.thirdParty}<span class="kv-muted">{m.components_third_party()}</span>{/if}
					{#if row.description}<span class="desc">{row.description}</span>{/if}
				</td>
				<td class="version">
					{#if next}<span class="once">{now ?? '—'} → <b>{next}</b></span>{:else}{now ?? '—'}{/if}
					{#if block}
						<span class="kv-note"><VersionBlock {block} /></span>
					{:else if update}
						<span class="kv-note once">
							{formatBytes(size, 1)}{#if notes.length}{' · '}<Button
									variant="link"
									ariaLabel={m.components_news_of({ name: row.title })}
									ariaExpanded={open}
									ariaControls="{uid}-{row.name}"
									onclick={() => (noted = open ? null : row.name)}>{m.update_whats_new()}</Button
								>{/if}
						</span>
					{/if}
				</td>
				<td class="state">
					<span class="status">
						<!-- Точка с подписью не расстаются: на узком экране вниз уходит только ссылка. -->
						<span class="what" class:busy={row.tone === 'busy'}>
							{#if row.tone === 'busy'}<LoadingSpinner size="sm" />{:else}<StatusDot variant={DOT[row.tone]} />{/if}
							<span>{row.status}</span>
						</span>
						{#if row.more}
							<Button
								variant="link"
								ariaLabel={row.more === 'reason' ? m.components_reason_of({ name: row.title }) : m.components_details_of({ name: row.title })}
								onclick={() => onopen(row.name)}>{row.more === 'reason' ? m.components_more_reason() : m.components_more_details()}</Button
							>
						{/if}
					</span>
				</td>
				<td class="size once">{row.diskBytes === null ? '—' : formatBytes(row.diskBytes, 1)}</td>
				{#if updating}
					<td class="kv-act act">
						{#if update && row.tone !== 'busy'}
							<Button
								variant="link"
								ariaLabel={m.components_update_of({ name: row.title })}
								disabled={locked}
								onclick={() => onupdate(row.name)}>{m.common_update()}</Button
							>
						{/if}
					</td>
				{/if}
			</tr>
			{#if open}
				<tr class="notes"><td colspan="5"><ComponentNotes id="{uid}-{row.name}" version={next ?? now ?? ''} {notes} /></td></tr>
			{/if}
		{/each}
	</tbody>
</table>

<style>
	.components td {
		vertical-align: top;
	}

	/* Только название с описанием: столбцу состояния перенос внутри слова отдал бы меньше слова. */
	.name {
		overflow-wrap: anywhere;
	}

	.desc {
		display: block;
		margin-top: 2px;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.once {
		white-space: nowrap;
	}

	.version b {
		font-weight: 500;
	}

	.version :global(.kv-link) {
		font-size: inherit;
	}

	.status {
		display: inline-flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 4px 8px;
	}

	.what {
		display: inline-flex;
		align-items: center;
		gap: 8px;
	}

	.components .open td {
		border-bottom: 0;
	}

	.components .notes td {
		padding-top: 0;
	}

	@media (min-width: 1161px) {
		.busy {
			white-space: nowrap;
		}
	}

	@media (max-width: 760px) {
		.components tbody tr:not(.notes) {
			grid-template: 'name name' auto 'version act' auto 'state size' auto / minmax(0, 1fr) auto;
			row-gap: 6px;
			padding: 12px 0;
		}

		.components .open {
			border-bottom: 0;
		}

		.name {
			grid-area: name;
		}

		.version {
			grid-area: version;
		}

		.state {
			grid-area: state;
		}

		.size {
			grid-area: size;
			align-self: start;
			justify-self: end;
			color: var(--color-text-muted);
		}

		.act {
			grid-area: act;
			align-self: start;
		}
	}
</style>
