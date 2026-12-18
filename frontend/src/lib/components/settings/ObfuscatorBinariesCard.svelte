<!--
  Карточка «Обфускаторы»: бинари wg-obfuscator ставятся и снимаются. Презентационная:
  запросы и статусы — у ObfuscatorBinariesSection.
-->
<script lang="ts" module>
	import type { ObfuscatorSubsystem } from '$lib/types';

	/** Строка обфускатора: его бинарь ставится и снимается. */
	export interface ObfuscatorBinaryRow {
		key: ObfuscatorSubsystem;
		label: string;
		/** Бинарь лежит на диске. */
		present: boolean;
		hasDownload?: boolean;
		clearBlocked?: boolean;
		recheck?: () => void;
		onclear?: () => void;
		installAvailable: boolean;
		updateAvailable: boolean;
		installedVersion?: string;
		installVersion?: string;
		busy: boolean;
		/** Туннели с этим обфускатором, включая выключенные: гейт удаления. */
		instances: number;
		oninstall: () => void;
		onuninstall: () => void;
	}
</script>

<script lang="ts">
	import type { Snippet } from 'svelte';
	import { m } from '$lib/i18n';
	import { Button, ConfirmModal } from '$lib/components/ui';
	import { Waypoints } from 'lucide-svelte';
	import ComponentRow from './ComponentRow.svelte';
	import SettingsSectionLabel from './SettingsSectionLabel.svelte';

	interface Props {
		rows: ObfuscatorBinaryRow[];
		/** Строка «Phobos в ядре» — под своей подсистемой; нет её строки — в конце. */
		phobosKernel?: Snippet;
	}

	let { rows, phobosKernel }: Props = $props();

	const hasPhobos = $derived(rows.some((p) => p.key === 'obf-phobos'));

	// Подсистема, ожидающая подтверждения удаления.
	let confirmRow = $state<ObfuscatorBinaryRow | null>(null);
</script>

{#if rows.length > 0 || phobosKernel}
	<div class="settings-block">
		<div class="card">
			<SettingsSectionLabel label={m.settings_proxy_binaries_title()} icon={Waypoints} tone="info" header />
			{#each rows as p (p.key)}
				<ComponentRow
					label={p.label}
					running={p.present}
					ariaLabel={p.present ? m.settings_obf_installed_aria({ label: p.label }) : m.settings_obf_not_installed_aria({ label: p.label })}
				>
					{#if p.present}
						<span class="component-sub">
							v{p.installedVersion ?? '?'}
							{#if p.instances > 0}· {m.settings_obf_instances({ count: p.instances })}{/if}
						</span>
						{#if p.updateAvailable && p.installVersion}
							<span class="component-sub">{m.settings_obf_update_available({ version: p.installVersion })}</span>
						{/if}
					{:else}
						<span class="component-sub">{m.settings_obf_not_installed()}</span>
					{/if}
					{#snippet actions()}
						{#if p.present}
							{#if p.updateAvailable && p.installAvailable}
								<Button variant="primary" size="sm" loading={p.busy} onclick={p.oninstall}>
									{m.common_update()}
								</Button>
							{/if}
							<Button
								variant="outline-danger"
								size="sm"
								loading={p.busy}
								disabled={p.instances > 0}
								title={p.instances > 0 ? m.settings_obf_remove_tunnels_first() : undefined}
								onclick={() => (confirmRow = p)}
							>
								{m.common_delete()}
							</Button>
						{:else if p.installAvailable}
							<Button variant="primary" size="sm" loading={p.busy} onclick={p.oninstall}>
								{m.settings_integrations_install()}
							</Button>
						{/if}
						{#if p.clearBlocked && p.hasDownload}
							<Button variant="secondary" size="sm" onclick={p.recheck}>{m.phobos_recheck()}</Button>
						{:else if !p.present && p.hasDownload && p.onclear}
							<Button variant="outline-danger" size="sm" disabled={p.instances > 0 || p.busy} onclick={() => (confirmRow = p)}>
								{m.settings_obf_clear()}
							</Button>
						{/if}
					{/snippet}
				</ComponentRow>
				{#if p.key === 'obf-phobos'}
					{@render phobosKernel?.()}
				{/if}
			{/each}
			{#if !hasPhobos}
				{@render phobosKernel?.()}
			{/if}
		</div>
	</div>
{/if}

{#if confirmRow}
	<ConfirmModal
		open={confirmRow !== null}
		title={confirmRow.present ? m.settings_obf_remove_title({ label: confirmRow.label }) : m.settings_obf_clear_title({ label: confirmRow.label })}
		message={confirmRow.present ? m.settings_obf_remove_message() : m.settings_obf_clear_message()}
		secondary={confirmRow.present ? m.settings_obf_remove_secondary() : ''}
		confirmLabel={m.common_delete()}
		variant="danger"
		onConfirm={() => {
			const row = confirmRow;
			confirmRow = null;
			if (row?.present) row.onuninstall();
			else row?.onclear?.();
		}}
		onClose={() => (confirmRow = null)}
	/>
{/if}
