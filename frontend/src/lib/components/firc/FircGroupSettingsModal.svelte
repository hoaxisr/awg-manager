<script lang="ts">
	import { untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import { Button, Badge, Toggle, Modal } from '$lib/components/ui';
	import { IconPickerModal, ServiceIcon } from '$lib/components/dnsroutes';
	import { presetCatalog } from '$lib/stores/presets';
	import { formatIconUrlHint } from '$lib/utils/custom-icon';
	import { LayoutGrid } from 'lucide-svelte';
	import { searchFircCatalog } from '$lib/utils/fircCatalogSearch';
	import {
		PROXY_GROUP_IFACE_PREFIX,
		groupCatalogIconSlug,
		intervalOptions,
		type GroupForm,
		type ProxyGroupSelectOption,
	} from '$lib/utils/fircGroups';
	import type { FircCatalog, FircListPreviewRes } from '$lib/types/firc';
	import FircGroupDnsSection from './FircGroupDnsSection.svelte';

	interface Props {
		open: boolean;
		mode: 'create' | 'edit';
		form: GroupForm;
		availableInterfaces: { value: string; label: string }[];
		proxyGroupOptions?: ProxyGroupSelectOption[];
		hadChain?: boolean;
		dohSupported: boolean;
		allowDoh: boolean;
		/** Почему форму не применить; пусто — применима. */
		formError?: string;
		/** Блок проверки доступности: только у цепочки Fallback из 2+ интерфейсов без привязанной прокси-группы. */
		showCheck: boolean;
		/** Имя прокси-группы, если проверка цепочки управляется через неё. */
		managedProxyGroupName?: string;
		catalog: FircCatalog | null;
		previewLoading: boolean;
		previewData: FircListPreviewRes | null;
		previewError: string | null;
		onclose: () => void;
		onsubmit: () => void;
		onpreview: () => void;
		onensureCatalog: () => void;
		onopenCatalog: () => void;
	}

	let {
		open,
		mode,
		form = $bindable(),
		availableInterfaces,
		proxyGroupOptions = [],
		hadChain = false,
		dohSupported,
		allowDoh,
		formError = '',
		showCheck,
		managedProxyGroupName = '',
		catalog,
		previewLoading,
		previewData,
		previewError,
		onclose,
		onsubmit,
		onpreview,
		onensureCatalog,
		onopenCatalog,
	}: Props = $props();

	let catalogSearch = $derived.by(() =>
		form.listEnabled ? searchFircCatalog(catalog, form.listUrl, 100) : { items: [], total: 0 },
	);
	let catalogMatches = $derived(catalogSearch.items);

	// Ошибка формы молчит, пока пользователь ничего не изменил и не пробовал применить.
	let openedForm = $state('');
	let attempted = $state(false);
	let iconPickerOpen = $state(false);
	$effect.pre(() => {
		if (!open) {
			iconPickerOpen = false;
			return;
		}
		openedForm = untrack(() => JSON.stringify(form));
		attempted = false;
		iconPickerOpen = false;
	});
	let catalogIconSlug = $derived(
		groupCatalogIconSlug($presetCatalog, form.listEnabled ? form.listUrl : undefined),
	);
	let stalePgSelected = $derived(
		form.iface.startsWith(PROXY_GROUP_IFACE_PREFIX) &&
			!proxyGroupOptions.some((o) => o.value === form.iface),
	);
	let shownError = $derived(
		attempted || stalePgSelected || JSON.stringify(form) !== openedForm ? formError : '',
	);

	function handleIfaceChange() {
		const opt = proxyGroupOptions.find((o) => o.value === form.iface);
		if (opt?.isChecklessChain && !hadChain && form.checkMode === 'none') {
			form.checkMode = 'url';
		}
	}

	function submit() {
		attempted = true;
		if (!formError) onsubmit();
	}
</script>

<!-- Modal 1: Group Create / Settings -->
<Modal
	{open}
	{onclose}
	title={mode === 'create' ? m.firc_groups_modal_create_title() : m.firc_groups_modal_edit_title()}
	size="lg"
>
	<div class="modal-form">
		<div class="field icon-form-group">
			<!-- svelte-ignore a11y_label_has_associated_control -->
			<label class="lbl">{m.routing_ip_icon()}</label>
			<div class="icon-row">
				<ServiceIcon
					name={form.name.trim() || m.firc_groups_unnamed()}
					iconUrl={form.iconUrl}
					iconSlug={catalogIconSlug}
					size={40}
				/>
				<div class="icon-meta">
					<div class="icon-src" title={form.iconUrl || undefined}>
						{form.iconUrl
							? formatIconUrlHint(form.iconUrl)
							: catalogIconSlug
								? m.firc_groups_icon_from_catalog()
								: m.routing_ip_icon_auto()}
					</div>
					<div class="icon-hint">{m.firc_groups_icon_formats_hint()}</div>
				</div>
				<Button variant="secondary" size="sm" onclick={() => (iconPickerOpen = true)}>
					{form.iconUrl ? m.routing_ip_card_change_icon() : m.routing_ip_icon_choose()}
				</Button>
			</div>
		</div>

		<div class="form-grid-2">
			<div class="field">
				<label class="lbl" for="firc-gm-name">{m.firc_groups_form_name()}</label>
				<input
					id="firc-gm-name"
					type="text"
					class="inp"
					placeholder={m.firc_groups_form_name_placeholder()}
					bind:value={form.name}
				/>
			</div>
			<div class="field">
				<label class="lbl" for="firc-gm-iface">{m.firc_groups_form_iface()}</label>
				<select id="firc-gm-iface" class="inp" bind:value={form.iface} onchange={handleIfaceChange}>
					{#if stalePgSelected}
						<option value={form.iface} disabled>{m.firc_groups_pg_not_found()}</option>
					{/if}
					{#if proxyGroupOptions.length > 0}
						<optgroup label={m.firc_bulk_groups_proxy_groups_opt()}>
							{#each proxyGroupOptions as opt (opt.value)}
								<option value={opt.value}>{opt.label}</option>
							{/each}
						</optgroup>
						<optgroup label={m.firc_bulk_groups_interfaces_opt()}>
							{#each availableInterfaces as opt (opt.value)}
								<option value={opt.value}>{opt.label}</option>
							{/each}
						</optgroup>
					{:else}
						{#each availableInterfaces as opt (opt.value)}
							<option value={opt.value}>{opt.label}</option>
						{/each}
					{/if}
				</select>
			</div>
		</div>

		<div class="sec-box">
			<FircGroupDnsSection bind:form {dohSupported} {allowDoh} />
		</div>

		{#if showCheck}
			<div class="sec-box">
				<div class="field">
					<label class="lbl" for="firc-gm-check-mode">{m.firc_group_check_label()}</label>
					<select id="firc-gm-check-mode" class="inp" bind:value={form.checkMode}>
						<option value="url">{m.firc_group_check_mode_url()}</option>
						<option value="keendns">{m.firc_group_check_mode_keendns()}</option>
						<option value="none">{m.firc_group_check_mode_none()}</option>
					</select>
				</div>
				{#if form.checkMode === 'url'}
					<div class="field mt-2">
						<label class="lbl" for="firc-gm-check-url">{m.firc_group_check_url_label()}</label>
						<input
							id="firc-gm-check-url"
							type="text"
							class="inp font-mono"
							placeholder={m.firc_group_check_url_placeholder()}
							bind:value={form.checkUrl}
						/>
						<p class="hint">
							{m.firc_group_check_url_hint()}
						</p>
					</div>
				{/if}
			</div>
		{:else if managedProxyGroupName}
			<div class="sec-box">
				<p class="hint">
					{m.firc_group_check_managed_by_pg({ name: managedProxyGroupName })}
				</p>
			</div>
		{/if}

		<div class="sec-box">
			<div class="field-row">
				<div class="field-row-info">
					<div class="field-title">{m.firc_groups_form_list_title()}</div>
					<div class="hint">{m.firc_groups_form_list_hint()}</div>
				</div>
				<div class="list-toggle-actions">
					<Button variant="secondary" size="sm" onclick={onopenCatalog}>
						{#snippet iconBefore()}<LayoutGrid size={13} />{/snippet}
						{m.firc_groups_service_catalog()}
					</Button>
					<Toggle
						checked={form.listEnabled}
						onchange={(v) => { form.listEnabled = v; if (v) onensureCatalog(); }}
						ariaLabel={m.firc_groups_form_list_toggle_aria()}
					/>
				</div>
			</div>

			{#if form.listEnabled}
				<div class="field mt-2">
					<label class="lbl" for="firc-gm-url">{m.firc_groups_form_list_url()}</label>
					<input
						id="firc-gm-url"
						type="text"
						class="inp font-mono"
						placeholder={m.firc_groups_form_list_url_placeholder()}
						bind:value={form.listUrl}
					/>
					{#if catalogMatches.length > 0}
						<div class="catalog-dropdown">
							{#each catalogMatches as hit (hit.url)}
								<button
									type="button"
									class="catalog-item"
									onclick={() => (form.listUrl = hit.url)}
								>
									<span class="font-mono">{hit.name}</span>
									<Badge variant="muted" size="sm">{hit.source}</Badge>
								</button>
							{/each}
							{#if catalogSearch.total > catalogMatches.length}
								<div class="catalog-more-hint">
									{m.firc_catalog_more_hint({ shown: catalogMatches.length, total: catalogSearch.total })}
								</div>
							{/if}
						</div>
					{/if}
				</div>

				<div class="form-grid-2 mt-2">
					<div class="field">
						<label class="lbl" for="firc-gm-interval">{m.firc_groups_form_interval()}</label>
						<select id="firc-gm-interval" class="inp" bind:value={form.listInterval}>
							{#each intervalOptions() as opt}
								<option value={opt.value}>{opt.label}</option>
							{/each}
						</select>
					</div>
					<div class="field" style="justify-content: flex-end;">
						<Button
							variant="secondary"
							size="sm"
							loading={previewLoading}
							onclick={onpreview}
						>
							{m.firc_groups_form_preview()}
						</Button>
					</div>
				</div>

				{#if previewError}
					<div class="preview-err">{previewError}</div>
				{:else if previewData}
					<div class="preview-box">
						<div>
							{m.firc_groups_form_preview_count()} <strong>{previewData.total ?? previewData.rules.length}</strong>
						</div>
						{#if previewData.rules.length > 0}
							<div class="preview-sample font-mono">
								{#each previewData.rules.slice(0, 8) as pr}
									<div>[{pr.type}] {pr.rule}</div>
								{/each}
							</div>
						{/if}
					</div>
				{/if}
			{/if}
		</div>
	</div>

	{#snippet actions()}
		<div class="modal-footer-btns">
			{#if shownError}<span class="form-err" role="alert">{shownError}</span>{/if}
			<Button variant="ghost" size="sm" onclick={onclose}>{m.common_cancel()}</Button>
			<Button variant="primary" size="sm" disabled={Boolean(shownError)} onclick={submit}>
				{mode === 'create' ? m.firc_groups_modal_create_btn() : m.common_apply()}
			</Button>
		</div>
	{/snippet}
</Modal>

<IconPickerModal
	open={iconPickerOpen}
	iconUrl={form.iconUrl}
	ruleName={form.name.trim() || m.firc_groups_unnamed()}
	onclose={() => (iconPickerOpen = false)}
	onapply={(newUrl) => {
		form.iconUrl = newUrl ?? undefined;
		iconPickerOpen = false;
	}}
/>

<style>
	.inp {
		padding: 5px 9px;
		border-radius: var(--radius-sm);
		background: var(--bg-primary);
		border: 1px solid var(--border);
		color: var(--text-primary);
		font-size: 12.5px;
		font-family: inherit;
	}

	.inp:focus {
		outline: none;
		border-color: var(--accent);
	}

	.modal-form {
		display: flex;
		flex-direction: column;
		gap: 12px;
	}

	.form-grid-2 {
		display: grid;
		grid-template-columns: 1fr 1fr;
		gap: 10px;
	}

	.sec-box {
		padding: 10px 12px;
		background: var(--bg-tertiary);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		display: flex;
		flex-direction: column;
		gap: 6px;
	}

	.field {
		display: flex;
		flex-direction: column;
		gap: 4px;
	}

	.field-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		flex-wrap: wrap;
		gap: 10px 12px;
		min-width: 0;
	}

	.field-row-info {
		flex: 1 1 180px;
		min-width: 0;
	}

	.field-title {
		font-size: 13px;
		font-weight: 600;
		color: var(--text-primary);
	}

	.lbl {
		font-size: 11.5px;
		color: var(--text-secondary);
		font-weight: 500;
	}

	.icon-form-group .icon-src {
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}

	.hint {
		margin: 0;
		font-size: 11.5px;
		color: var(--text-muted);
		line-height: 1.4;
	}

	.catalog-dropdown {
		max-height: 220px;
		overflow-y: auto;
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		background: var(--bg-secondary);
		display: flex;
		flex-direction: column;
	}

	.catalog-more-hint {
		padding: 5px 10px;
		font-size: 11px;
		color: var(--text-muted);
		border-top: 1px solid var(--border);
		background: var(--bg-tertiary);
	}

	.catalog-item {
		display: flex;
		align-items: center;
		justify-content: space-between;
		padding: 5px 10px;
		border: 0;
		background: transparent;
		color: var(--text-primary);
		font-size: 12px;
		cursor: pointer;
		text-align: left;
	}

	.catalog-item:hover {
		background: var(--bg-tertiary);
	}

	.preview-err {
		font-size: 12px;
		color: var(--color-danger);
	}

	.preview-box {
		font-size: 12px;
		color: var(--text-secondary);
		display: flex;
		flex-direction: column;
		gap: 4px;
	}

	.preview-sample {
		max-height: 120px;
		overflow-y: auto;
		padding: 6px;
		background: var(--bg-primary);
		border: 1px solid var(--border);
		border-radius: 4px;
		font-size: 11px;
	}

	.form-err {
		flex: 1 1 100%;
		font-size: 12px;
		color: var(--color-error);
		overflow-wrap: anywhere;
	}

	.modal-footer-btns {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: flex-end;
		gap: 8px;
		width: 100%;
	}

	.mt-2 {
		margin-top: 8px;
	}

	.list-toggle-actions {
		display: inline-flex;
		align-items: center;
		gap: 8px;
		flex-shrink: 0;
	}

	@media (max-width: 768px) {
		.form-grid-2 {
			grid-template-columns: 1fr;
		}
	}
</style>
