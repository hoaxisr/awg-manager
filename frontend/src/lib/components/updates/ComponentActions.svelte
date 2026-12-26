<!-- Кнопки действий компонента и подтверждения необратимых. Действия присылает ядро. -->
<script lang="ts" module>
	import { installModule, moduleAction, uninstallModule, type KeepSettings } from '$lib/api/coreModules';

	/** Отправить ядру действие из `row.actions`. */
	export function runAction(name: string, action: string, settings: KeepSettings): Promise<void> {
		if (action === 'install') return installModule(name);
		if (action === 'uninstall') return uninstallModule(name, settings);
		return moduleAction(name, action as 'start' | 'stop' | 'reset');
	}
</script>

<script lang="ts">
	import type { ModuleRow } from '$lib/api/coreModules';
	import { m } from '$lib/i18n';
	import { Button, ConfirmModal } from '$lib/components/ui';
	import { actionLabel } from './view';

	interface Props {
		row: ModuleRow;
		/** Название на языке панели. */
		title: string;
		busy: boolean;
		/** Идёт операция: ставить и удалять ядро откажется — операция у него одна на всех. Остальное — по `row.actions`. */
		operating: boolean;
		/** Главная кнопка на странице — «Установить»/«Обновить», иначе «Запустить»; в окне главной нет. */
		page?: boolean;
		onaction: (action: string, settings: KeepSettings) => void;
	}

	let { row, title, busy, operating, page = false, onaction }: Props = $props();

	/** Необратимое действие ждёт подтверждения. */
	let asking = $state<'reset' | 'uninstall' | null>(null);
	let withSettings = $state(false);

	const actions = $derived(
		row.actions.flatMap((id) => {
			const label = actionLabel(id, row);
			return label === null ? [] : [{ id, label }];
		}),
	);
	const main = $derived(page ? ['start', 'install'].find((id) => row.actions.includes(id)) : undefined);

	const ordered = $derived(actions.toSorted((a, b) => Number(b.id === main) - Number(a.id === main)));

	function act(id: string): void {
		if (id === 'reset' || id === 'uninstall') {
			withSettings = false;
			asking = id;
		} else onaction(id, 'keep');
	}

	function confirmed(): void {
		if (asking === null) return;
		onaction(asking, withSettings ? 'delete' : 'keep');
		asking = null;
	}
</script>

{#if actions.length}
	<!-- На странице — как у других разделов: одна кнопка, прочее ссылками; в окне — кнопки. -->
	<div class={page ? 'kv-links' : 'kv-actions'}>
		{#each ordered as { id, label } (id)}
			{@const off = busy || (operating && (id === 'install' || id === 'uninstall'))}
			{#if page && id !== main}
				<button type="button" class="kv-link" class:kv-link-danger={id === 'uninstall'} disabled={off} onclick={() => act(id)}>{label}</button>
			{:else}
				<Button variant={page ? 'primary' : id === 'uninstall' ? 'outline-danger' : 'secondary'} size="md" disabled={off} onclick={() => act(id)}>{label}</Button>
			{/if}
		{/each}
	</div>
{/if}

<ConfirmModal
	open={asking === 'reset'}
	title={m.components_reset_title({ name: title })}
	message={m.components_reset_message()}
	confirmLabel={m.components_action_reset()}
	onConfirm={confirmed}
	onClose={() => (asking = null)}
/>
<ConfirmModal
	open={asking === 'uninstall'}
	title={m.components_uninstall_title({ name: title })}
	message={row.hookless ? m.components_uninstall_hookless() : ''}
	onConfirm={confirmed}
	onClose={() => (asking = null)}
>
	<label class="with-settings">
		<input type="checkbox" bind:checked={withSettings} />
		<span>{m.components_with_settings()}</span>
	</label>
	<p class="kept">{withSettings ? m.components_own_settings_deleted() : m.components_own_settings_kept()}</p>
</ConfirmModal>

<style>
	/* Снизу вместе с отступом окна и карточки — как по бокам: футера у них нет. */
	.kv-actions,
	.kv-links {
		margin-top: 16px;
	}

	.with-settings {
		display: flex;
		align-items: center;
		gap: 8px;
		margin: 0;
	}

	.kept {
		margin: 6px 0 0;
		font-size: 13px;
		color: var(--color-text-muted);
	}

	@media (max-width: 640px) {
		.kv-actions > :global(.btn) {
			flex: 1 1 auto;
		}
	}
</style>
