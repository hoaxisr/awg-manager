<script lang="ts">
	import { m } from '$lib/i18n';
	import { notifyDeleteFailure } from '$lib/utils/failure';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import { Button, ConfirmModal } from '$lib/components/ui';
	import { Trash2, Edit3 } from 'lucide-svelte';
	import CreateIcon from '$lib/components/ui/icons/CreateIcon.svelte';
	import type { SingboxRouterDNSRewrite } from '$lib/types';
	import DNSRewriteEditModal from './DNSRewriteEditModal.svelte';

	interface Props {
		rewrites: SingboxRouterDNSRewrite[];
		/** Выполняет правку и перечитывает список; по устаревшему списку правку отклоняет. */
		editRows: (change: () => Promise<void>) => Promise<void>;
		/** Перечитывает список: добавлению номер строки не нужен. */
		reload: () => Promise<void>;
		/** Показывать встроенный заголовок (счётчик + кнопка «Добавить»). */
		showHeader?: boolean;
		hideColumnHeader?: boolean;
		/** Режим добавления — bindable, чтобы триггерить add из родителя. */
		addMode?: boolean;
	}
	let { rewrites, editRows, reload, showHeader = true, hideColumnHeader = false, addMode = $bindable(false) }: Props = $props();

	// Вместе с номером запоминается сама запись: список под окном может
	// перечитаться, а сервер сверяет ту, которую человек видел.
	let edit = $state.raw<{ index: number; rewrite: SingboxRouterDNSRewrite } | null>(null);
	let del = $state.raw<{ index: number; rewrite: SingboxRouterDNSRewrite } | null>(null);
	let deleteBusy = $state(false);

	function requestEdit(i: number): void {
		if (rewrites[i]?.managed) {
			notifications.info(m.routing_singbox_rewrite_managed_notice());
			return;
		}
		edit = { index: i, rewrite: rewrites[i] };
	}

	function requestDelete(i: number): void {
		if (rewrites[i]?.managed) {
			notifications.info(m.routing_singbox_rewrite_managed_notice());
			return;
		}
		del = { index: i, rewrite: rewrites[i] };
	}

	async function confirmDelete(): Promise<void> {
		if (del === null) return;
		const { index, rewrite } = del;
		deleteBusy = true;
		try {
			await editRows(() => api.singboxRouterDeleteDNSRewrite(index, rewrite));
			notifications.success(m.routing_singbox_rewrite_deleted({ pattern: rewrite.pattern }));
		} catch (e) {
			notifyDeleteFailure(rewrite.pattern, e);
		} finally {
			deleteBusy = false;
			del = null;
		}
	}
</script>

{#snippet createIcon()}
	<CreateIcon />
{/snippet}

{#if showHeader}
	<div class="header">
		<div class="hint">{m.routing_singbox_rewrites_count({ count: rewrites.length })}</div>
		<Button variant="primary" size="sm" onclick={() => (addMode = true)} iconBefore={createIcon}>
			{m.common_add()}
		</Button>
	</div>
{/if}

{#if rewrites.length === 0}
	<div class="empty">
		{m.routing_singbox_rewrites_empty()}
	</div>
{:else}
	{#if !hideColumnHeader}
		<div class="col-header">
			<div>{m.routing_singbox_rewrite_col_pattern()}</div>
			<div></div>
			<div>{m.routing_singbox_rewrite_col_ips()}</div>
			<div class="actions-head">{m.routing_singbox_rewrite_col_actions()}</div>
		</div>
	{/if}
	<div class="rows">
		{#each rewrites as rw, i (i)}
			<div
				class="row"
				role="button"
				tabindex="0"
				onclick={() => requestEdit(i)}
				onkeydown={(e) => {
					if (e.target !== e.currentTarget) return;

					if (e.key === 'Enter' || e.key === ' ') {
						e.preventDefault();
						requestEdit(i);
					}
				}}
				aria-label={m.routing_singbox_rewrite_edit_aria({ pattern: rw.pattern })}
				title={m.routing_singbox_rewrite_edit_row_title({ pattern: rw.pattern })}
			>
				<code class="pat mono" title={rw.pattern}>{rw.pattern}</code>
				{#if rw.managed}
					<span class="managed" title={m.routing_singbox_rewrite_managed_by_preset()}>{rw.managed}</span>
				{/if}
				<span class="arrow">→</span>
				<span class="ips-line">
					<span class="mobile-arrow">→</span>
					<span class="ips mono" title={rw.ips.join(', ')}>{rw.ips.join(', ')}</span>
				</span>
				<div class="row-actions">
					<button
						type="button"
						class="route-action-btn"
						onclick={(e) => {
							e.stopPropagation();
							requestEdit(i);
						}}
						aria-label={m.routing_singbox_rewrite_edit_aria({ pattern: rw.pattern })}
						title={m.routing_singbox_rewrite_edit_row_title({ pattern: rw.pattern })}
					>
						<Edit3 size={15} />
					</button>
					<button
						type="button"
						class="route-action-btn danger"
						onclick={(e) => {
							e.stopPropagation();
							requestDelete(i);
						}}
						aria-label={m.routing_singbox_rewrite_delete_aria({ pattern: rw.pattern })}
						title={m.routing_singbox_rewrite_delete_row_title({ pattern: rw.pattern })}
					>
						<Trash2 size={15} />
					</button>
				</div>
			</div>
		{/each}
	</div>
{/if}

{#if addMode}
	<DNSRewriteEditModal
		onClose={() => (addMode = false)}
		onSave={async (rw) => {
			await api.singboxRouterAddDNSRewrite(rw);
			addMode = false;
			await reload();
		}}
	/>
{/if}

{#if edit !== null}
	{@const { index, rewrite } = edit}
	<DNSRewriteEditModal
		{rewrite}
		onClose={() => (edit = null)}
		onSave={(rw) =>
			editRows(async () => {
				await api.singboxRouterUpdateDNSRewrite(index, rw, rewrite);
				edit = null;
			})}
	/>
{/if}

<ConfirmModal
	open={del !== null}
	title={m.routing_singbox_rewrite_delete_title()}
	message={del !== null ? m.routing_singbox_rewrite_delete_message({ pattern: del.rewrite.pattern }) : ''}
	busy={deleteBusy}
	onConfirm={confirmDelete}
	onClose={() => { if (!deleteBusy) del = null; }}
/>

<style>
	.header {
		display: flex;
		justify-content: space-between;
		align-items: center;
		margin-bottom: 0.75rem;
	}
	.hint {
		color: var(--muted-text);
		font-size: 0.85rem;
	}
	.empty {
		padding: 14px;
		color: var(--text-muted);
		text-align: center;
		font-size: 12px;
	}
	.col-header {
		display: grid;
		grid-template-columns: minmax(0, 1fr) 16px minmax(0, 1fr) auto;
		gap: 0.4rem;
		padding: 0.25rem 0.75rem;
		font-size: 0.65rem;
		letter-spacing: 0.5px;
		text-transform: uppercase;
		color: var(--muted-text);
	}
	.actions-head {
		text-align: right;
		white-space: nowrap;
	}
	.rows {
		display: grid;
		gap: 0.2rem;
		min-width: 0;
	}
	.row {
		transition: background-color 0.15s ease;
		display: grid;
		grid-template-columns: minmax(0, 1fr) 16px minmax(0, 1fr) auto;
		gap: 0.4rem;
		align-items: center;
		min-width: 0;
		background: var(--surface-bg);
		padding: 0.5rem 0.75rem;
		border-radius: 4px;
		cursor: pointer;
	}

	.row:focus-visible {
		outline: 2px solid var(--color-accent, var(--accent));
		outline-offset: 2px;
	}

	.row-actions {
		display: flex;
		flex-wrap: nowrap;
		align-items: center;
		justify-content: flex-end;
		gap: 4px;
		flex-shrink: 0;
	}
	.ips-line {
		min-width: 0;
		display: inline-flex;
		align-items: center;
		gap: 0.35rem;
	}
	.mobile-arrow {
		display: none;
	}

	.mono {
		font-family: ui-monospace, monospace;
		font-size: 0.8rem;
	}
	.pat {
		color: var(--text);
		min-width: 0;
		white-space: normal;
		overflow: visible;
		text-overflow: initial;
		overflow-wrap: anywhere;
		word-break: normal;
		line-height: 1.35;
	}
	.managed {
		font-size: 0.65rem;
		color: var(--text-muted);
		border: 1px solid var(--border, #333);
		border-radius: 4px;
		padding: 0 0.35rem;
		line-height: 1.4;
		align-self: center;
	}
	.ips {
		color: var(--success, #22c55e);
		min-width: 0;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	@media (hover: hover) and (pointer: fine) {
		.row:hover {
			background: color-mix(in srgb, var(--bg-hover) 70%, transparent);
		}
	}

	@media (max-width: 720px) {
		.col-header {
			display: none;
		}

		.rows {
			gap: 0;
		}

		.row {
			grid-template-columns: minmax(0, 1fr) auto;
			grid-template-areas:
				'pattern actions'
				'ips actions';
			gap: 0.5rem 0.625rem;
			padding: 0.75rem 0.875rem;
			border: 0;
			border-radius: 0;
			border-bottom: 1px solid var(--border);
			background: transparent;
		}

		.row:last-child {
			border-bottom: 0;
		}

		.pat { grid-area: pattern; }
		.ips-line {
			grid-area: ips;
			display: inline-flex;
			align-items: center;
			gap: 0.35rem;
			min-width: 0;
		}
		.pat {
			white-space: normal;
			overflow: visible;
			text-overflow: initial;
			overflow-wrap: anywhere;
			word-break: normal;
		}
		.arrow { display: none; }
		.mobile-arrow {
			display: inline;
			flex: 0 0 auto;
			color: var(--muted-text);
			line-height: 1;
			opacity: 0.85;
		}
		.ips {
			min-width: 0;
			white-space: normal;
			overflow-wrap: anywhere;
		}
		.row-actions {
			grid-area: actions;
			align-self: center;
		}
	}
</style>
