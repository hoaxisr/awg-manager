<!-- Под найденными: сайты с правилом от поиска и адреса, у которых имени сайта нет. -->
<script lang="ts">
	import { Button, RowMenu, RowMenuItem } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { AutolistStore } from './autolist.svelte';
	import type { AutolistState } from './autolistApi';
	import type { addedRows, addressRows } from './unopenedRows';

	interface Props {
		store: AutolistStore;
		state: AutolistState;
		added: ReturnType<typeof addedRows>;
		addresses: ReturnType<typeof addressRows>;
		readonly: boolean;
	}

	let { store, state, added, addresses, readonly }: Props = $props();
</script>

{#if added.length}
	<div class="head">
		<h2 class="kv-title">{m.m_firc_un_added()}</h2>
		{#if !readonly && state.running}
			<Button size="sm" disabled={state.checking || store.pending.has('recheck')} onclick={() => void store.recheck()}>
				{state.checking ? m.m_firc_un_rechecking() : m.m_firc_un_recheck()}
			</Button>
		{/if}
	</div>
	<table class="kv-table added">
		<tbody>
			{#each added as row (row.groupId + row.ruleId)}
				<tr>
					<td>
						<b>{row.domain}</b>
						{#if row.off}<small>{m.m_firc_un_opens()}</small>{/if}
					</td>
					<td class="to">→ {row.group}</td>
					<td class="act">
						{#if !readonly}
							<Button
								variant="link"
								class="kv-link-danger"
								disabled={store.pending.has(row.domain)}
								onclick={() => void store.remove(row.groupId, row.ruleId, row.domain)}
							>
								{m.m_firc_un_remove()}
							</Button>
						{/if}
					</td>
				</tr>
			{/each}
		</tbody>
	</table>
{/if}

{#if addresses.length}
	<div class="head">
		<h2 class="kv-title">{m.m_firc_un_addresses()}</h2>
	</div>
	<table class="kv-table missed">
		<tbody>
			{#each addresses as row (row.key)}
				{@const busy = store.pending.has(row.key)}
				<tr>
					<td>
						<b>{row.source.address}</b>
						<small>{[row.source.ptr, `${row.source.proto}/${row.source.port}`].filter(Boolean).join(' · ')}</small>
					</td>
					<td class="who">{row.who}</td>
					<td class="to">{row.added ? `→ ${row.added}` : ''}</td>
					<td class="act">
						{#if !readonly}
							<RowMenu ariaLabel={m.m_firc_un_actions({ site: row.source.address })}>
								{#snippet menu(close: () => void)}
									{#if !row.added}
										{#each row.groups as group (group.id)}
											<RowMenuItem {close} disabled={busy} onclick={() => void store.addAddress(row.key, group.id, row.source)}>
												{m.m_firc_un_add_to({ group: group.name })}
											</RowMenuItem>
										{/each}
									{/if}
									<RowMenuItem {close} disabled={busy} onclick={() => void store.dismissAddress(row.key, row.source)}>
										{m.m_firc_un_dismiss()}
									</RowMenuItem>
								{/snippet}
							</RowMenu>
						{/if}
					</td>
				</tr>
			{/each}
		</tbody>
	</table>
{/if}

<style>
	.head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		margin: 26px 0 10px;
	}

	.kv-table {
		margin-top: 0;
		border-top: 1px solid var(--color-border);
	}

	td {
		overflow-wrap: anywhere;
	}

	b {
		font-weight: 500;
	}

	small {
		display: block;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	.act {
		width: 1%;
		text-align: right;
		white-space: nowrap;
	}

	@media (max-width: 760px) {
		.kv-table tr {
			grid-template-columns: minmax(0, 1fr) auto;
		}

		.added td:first-child {
			grid-column: 1 / -1;
		}

		.missed td:first-child,
		.who,
		.to {
			grid-column: 1;
		}

		.act {
			width: auto;
		}

		.missed .act {
			grid-area: 1 / 2;
		}
	}
</style>
