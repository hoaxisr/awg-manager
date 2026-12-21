<script lang="ts">
	// Шаг 3 мастера внешнего доступа: адрес подключения, KeenDNS, порты и Reality.
	import { m } from '$lib/i18n';
	import { Button, Dropdown, Input, Toggle } from '$lib/components/ui';
	import type { KeenDNSDiscovery, KeenDNSPublication } from '$lib/types/serverWizard';
	import type { XrayRealityState, XrayRealityTransport } from '$lib/types/xray';
	import type { ExternalAccessWizardDraft, validateKeenDNSLabelClient } from './externalAccessModel';
	import KeenDnsAddressBox from './KeenDnsAddressBox.svelte';
	import RealityFields from '../reality/RealityFields.svelte';
	import PortField from '../PortField.svelte';
	import { isValidPort } from '../portValidation';
	import { AlertTriangle, ChevronDown, ChevronUp } from 'lucide-svelte';

	type KeenDNSMode = 'manual' | 'existing' | 'create';

	interface Props {
		draft: ExternalAccessWizardDraft;
		isRealityOnly: boolean;
		isTgDirectOnly: boolean;
		usesReality: boolean;
		wantXray: boolean;
		wantTgWeb: boolean;
		wantTgDirect: boolean;
		grayIPDetected?: boolean;
		effectiveDirectHost?: string;
		isDirectHostCloudKeenDNS?: boolean;
		isDirectPortInvalid?: boolean;
		isRealityPublicHostCloudKeenDNS?: boolean;
		realityPublicHostRequired?: boolean;
		detectedMtprotoWhiteIP: string;
		keenDNSBaseDomain: string;
		keenDNSBaseIsDirect: boolean;
		detectedMtprotoDirectDomain: string;
		keendnsInfo: KeenDNSDiscovery | null;
		keendnsAvailable: boolean;
		keendnsValidation: ReturnType<typeof validateKeenDNSLabelClient>;
		keendnsLabelConflict: string;
		previewKeenDNSFqdn: string;
		compatibleKeenDNSPublications: KeenDNSPublication[];
		realityState: XrayRealityState | null;
		realityPort: number;
		realityTransport: XrayRealityTransport;
		realityDest: string;
		realityServerName: string;
		realityPublicHost: string;
		showAdvancedAddresses: boolean;
		onsetkeendnsmode: (mode: KeenDNSMode) => void;
		onapplypublication: (label: string, fqdn: string) => void;
		onsynckeendns: () => void;
		onswitchtowebbridge?: () => void;
		onswitchtowebonly?: () => void;
		onswitchtovlessdomain?: () => void;
	}

	let {
		draft = $bindable(),
		isRealityOnly,
		isTgDirectOnly,
		usesReality,
		wantXray,
		wantTgWeb,
		wantTgDirect,
		grayIPDetected = false,
		effectiveDirectHost = '',
		isDirectHostCloudKeenDNS = false,
		isDirectPortInvalid = false,
		isRealityPublicHostCloudKeenDNS = false,
		realityPublicHostRequired = false,
		detectedMtprotoWhiteIP,
		keenDNSBaseDomain,
		keenDNSBaseIsDirect,
		detectedMtprotoDirectDomain,
		keendnsInfo,
		keendnsAvailable,
		keendnsValidation,
		keendnsLabelConflict,
		previewKeenDNSFqdn,
		compatibleKeenDNSPublications,
		realityState = $bindable(),
		realityPort = $bindable(),
		realityTransport = $bindable(),
		realityDest = $bindable(),
		realityServerName = $bindable(),
		realityPublicHost = $bindable(),
		showAdvancedAddresses = $bindable(),
		onsetkeendnsmode,
		onapplypublication,
		onsynckeendns,
		onswitchtowebbridge,
		onswitchtowebonly,
		onswitchtovlessdomain,
	}: Props = $props();

	// Запасного адреса нет — прямой надо указать.
	let mustSetDirectHost = $derived(
		(draft.originType === 'cloud_address' && draft.keendnsMode !== 'manual') || !effectiveDirectHost
	);

	const TLS_SNI_PRESETS = [
		{ domain: 'www.google.com', label: 'Google (www.google.com)' },
		{ domain: 'www.microsoft.com', label: 'Microsoft (www.microsoft.com)' },
		{ domain: 'www.apple.com', label: 'Apple (www.apple.com)' },
		{ domain: 'dl.google.com', label: 'Google Downloads (dl.google.com)' },
	];
	const directPortError = $derived(
		draft.directPort === draft.dispatcherPort
			? m.servers_ext_wiz_s3_direct_port_dispatcher({ port: draft.dispatcherPort })
			: m.servers_ext_wiz_s3_direct_port_invalid(),
	);
	const cloudHostError = $derived(m.servers_ext_wiz_s3_cloud_host_error({ domain: effectiveDirectHost || draft.directHost.trim() }));
	const tlsOptions = $derived([
		...TLS_SNI_PRESETS.map((p) => ({ value: p.domain, label: p.label })),
		{ value: '__custom__', label: m.servers_ext_wiz_s3_tls_custom() },
	]);
</script>

{#snippet tlsField()}
	<Dropdown
		label={m.servers_ext_wiz_s3_tls_domain()}
		options={tlsOptions}
		value={draft.tlsPreset}
		onchange={(v) => (draft.tlsPreset = v)}
		fullWidth
	/>
	{#if draft.tlsPreset === '__custom__'}
		<Input
			ariaLabel={m.servers_ext_wiz_s3_tls_custom()}
			spellcheck={false}
			fullWidth
			bind:value={draft.customTlsDomain}
			placeholder="example.com"
		/>
	{/if}
{/snippet}

<div class="step-section">
	<h3 class="step-heading">{m.servers_ext_wiz_s3_heading()}</h3>

	{#if isRealityOnly}
		<p class="step-desc">
			{m.servers_ext_wiz_s3_reality_desc()}
		</p>
		<div class="origin-box">
			<RealityFields
				rs={realityState}
				dispatcherPort={draft.dispatcherPort}
				bind:port={realityPort}
				bind:transport={realityTransport}
				bind:dest={realityDest}
				bind:serverName={realityServerName}
				bind:publicHost={realityPublicHost}
				cloudHostError={isRealityPublicHostCloudKeenDNS
					? m.servers_ext_wiz_s3_reality_cloud_host_error({
							domain: realityPublicHost.trim(),
						})
					: ''}
				publicHostRequiredHint={realityPublicHostRequired
					? m.servers_ext_wiz_s3_reality_public_host_required()
					: ''}
				{onswitchtovlessdomain}
				onrefreshed={(fresh) => (realityState = fresh)}
			/>
		</div>
	{:else if isTgDirectOnly}
		<p class="step-desc">
			{m.servers_ext_wiz_s3_tg_only_desc()}
		</p>
		<div class="origin-box">
			<div class="origin-header-row">
				<span class="origin-title">{m.servers_ext_wiz_s3_tg_direct_title()}</span>
				{#if keenDNSBaseDomain || detectedMtprotoWhiteIP}
					<div class="pills-row">
						{#if keenDNSBaseDomain}
							<button
								type="button"
								class="pill-btn"
								class:pill-warn={!keenDNSBaseIsDirect}
								class:active={draft.directHost.trim().toLowerCase() === keenDNSBaseDomain.toLowerCase()}
								onclick={() => (draft.directHost = keenDNSBaseDomain)}
							>
								{m.servers_ext_wiz_s3_tg_3rd_domain_pill({ domain: keenDNSBaseDomain })}{keenDNSBaseIsDirect ? '' : ` ${m.servers_ext_wiz_s3_tg_cloud_suffix()}`}
							</button>
						{/if}
						{#if detectedMtprotoWhiteIP}
							<button
								type="button"
								class="pill-btn"
								class:active={draft.directHost.trim() === detectedMtprotoWhiteIP}
								onclick={() => (draft.directHost = detectedMtprotoWhiteIP)}
							>
								{m.servers_ext_wiz_s3_tg_white_ip_pill({ ip: detectedMtprotoWhiteIP })}
							</button>
						{/if}
					</div>
				{/if}
			</div>
			<div class="field-block">
				<Input
					label={m.servers_ext_wiz_s3_tg_direct_host_label()}
					help={m.servers_ext_wiz_s3_tg_direct_only_hint()}
					error={isDirectHostCloudKeenDNS ? cloudHostError : undefined}
					spellcheck={false}
					fullWidth
					bind:value={draft.directHost}
					placeholder={detectedMtprotoDirectDomain || detectedMtprotoWhiteIP || m.servers_ext_wiz_s3_tg_direct_host_ph()}
				/>
				{#if isDirectHostCloudKeenDNS}
					{#if onswitchtowebbridge}
						<div>
							<Button variant="primary" size="sm" onclick={onswitchtowebbridge}>
								{m.servers_ext_wiz_s2_tg_switch_web()}
							</Button>
						</div>
					{/if}
				{:else if keenDNSBaseDomain && !keenDNSBaseIsDirect}
					<div class="scheme-warn-note" style="margin-top: 2px;">
						<AlertTriangle size={14} />
						<span>
							{m.servers_ext_wiz_s3_tg_cloud_warn_before()} <strong class="mono">{keenDNSBaseDomain}</strong> {m.servers_ext_wiz_s3_tg_cloud_warn_after()}
						</span>
					</div>
				{/if}
			</div>

			<div class="form-grid-2">
				<div class="field-block">
					{@render tlsField()}
				</div>

				<PortField
					label={m.servers_ext_wiz_s3_tg_only_port_label()}
					help={m.servers_ext_wiz_s3_tg_only_port_hint()}
					min="1024"
					error={isDirectPortInvalid && draft.directPort ? directPortError : undefined}
					bind:value={draft.directPort}
				/>
			</div>
		</div>
	{:else}
	{#if draft.connectionWay === 'direct'}
		<!-- Схема: Напрямую к адресу роутера -->
		<p class="step-desc">
			{m.servers_ext_wiz_s3_direct_desc()}
		</p>

		<KeenDnsAddressBox
			variant="direct"
			mode={draft.keendnsMode}
			bind:label={draft.keendnsLabel}
			{keendnsInfo}
			{keendnsAvailable}
			validation={keendnsValidation}
			labelConflict={keendnsLabelConflict}
			previewFqdn={previewKeenDNSFqdn}
			publications={compatibleKeenDNSPublications}
			onsetmode={onsetkeendnsmode}
			{onapplypublication}
			onsync={onsynckeendns}
		>
			{#snippet manual()}
				<Input
					label={m.servers_ext_wiz_s3_phone_addr()}
					help={m.servers_ext_wiz_s3_phone_addr_hint()}
					spellcheck={false}
					fullWidth
					bind:value={draft.publicDomain}
					placeholder="connect.example.keenetic.pro"
				/>
			{/snippet}
		</KeenDnsAddressBox>
	{:else}
		<!-- Схема: Через внешний сервис с вашим доменом -->
		<p class="step-desc">
			{m.servers_ext_wiz_s3_ext_desc()}
		</p>

		{#if wantXray || wantTgWeb}
			<Input
				label={m.servers_ext_wiz_s3_ext_phone_addr()}
				help={m.servers_ext_wiz_s3_ext_phone_addr_hint()}
				spellcheck={false}
				fullWidth
				bind:value={draft.publicDomain}
				placeholder="access.example.com"
			/>
		{/if}

		{#if draft.selectedKind === 'both' && wantTgWeb}
			<Toggle
				size="sm"
				label={m.servers_ext_wiz_s3_separate_tg()}
				checked={draft.useSeparateTgDomain}
				onchange={(on) => (draft.useSeparateTgDomain = on)}
			/>

			{#if draft.useSeparateTgDomain}
				<Input
					label={m.servers_ext_wiz_s3_tg_domain()}
					spellcheck={false}
					fullWidth
					bind:value={draft.tgPublicDomain}
					placeholder="tg.example.com"
				/>
			{/if}
		{/if}

		<KeenDnsAddressBox
			variant="ext"
			mode={draft.keendnsMode}
			bind:label={draft.keendnsLabel}
			{keendnsInfo}
			{keendnsAvailable}
			validation={keendnsValidation}
			labelConflict={keendnsLabelConflict}
			previewFqdn={previewKeenDNSFqdn}
			publications={compatibleKeenDNSPublications}
			onsetmode={onsetkeendnsmode}
			{onapplypublication}
			onsync={onsynckeendns}
		>
			{#snippet manual()}
				<div class="form-grid-3">
					<Input
						label={m.servers_ext_wiz_s3_router_addr()}
						spellcheck={false}
						fullWidth
						bind:value={draft.originHost}
						placeholder={m.servers_ext_wiz_s3_router_addr_ph()}
					/>
					<Dropdown
						label={m.servers_ext_wiz_s3_protocol()}
						options={[
							{ value: 'http', label: 'HTTP' },
							{ value: 'https', label: 'HTTPS' },
						]}
						value={draft.originScheme}
						onchange={(v) => (draft.originScheme = v as 'http' | 'https')}
						fullWidth
					/>
					<!-- Пустой порт источника — порт диспетчера (так решает бэкенд). -->
					<PortField
						label={m.servers_wizard_result_param_port()}
						required={false}
						placeholder={String(draft.dispatcherPort)}
						bind:value={draft.originPort}
					/>
				</div>
			{/snippet}
		</KeenDnsAddressBox>
	{/if}

	{#if wantTgDirect}
		<div class="origin-box">
			{#if (draft.originType === 'cloud_address' || grayIPDetected) && onswitchtowebonly}
				<div class="dual-cgnat-warn-box">
					<AlertTriangle size={15} class="warn-icon" />
					<div class="dual-cgnat-warn-body">
						<span>{m.servers_ext_wiz_s3_dual_cgnat_warn()}</span>
						<div>
							<Button variant="secondary" size="sm" onclick={onswitchtowebonly}>
								{m.servers_ext_wiz_s3_disable_mtproto_btn()}
							</Button>
						</div>
					</div>
				</div>
			{/if}
			<div class="origin-header-row">
				<span class="origin-title">{m.servers_ext_wiz_s3_tg_direct_title()}</span>
				{#if keenDNSBaseDomain || detectedMtprotoWhiteIP}
					<div class="pills-row">
						{#if keenDNSBaseDomain}
							<button
								type="button"
								class="pill-btn"
								class:pill-warn={!keenDNSBaseIsDirect}
								class:active={draft.directHost.trim().toLowerCase() === keenDNSBaseDomain.toLowerCase()}
								onclick={() => (draft.directHost = keenDNSBaseDomain)}
							>
								{m.servers_ext_wiz_s3_tg_3rd_domain_pill({ domain: keenDNSBaseDomain })}{keenDNSBaseIsDirect ? '' : ` ${m.servers_ext_wiz_s3_tg_cloud_suffix()}`}
							</button>
						{/if}
						{#if detectedMtprotoWhiteIP}
							<button
								type="button"
								class="pill-btn"
								class:active={draft.directHost.trim() === detectedMtprotoWhiteIP}
								onclick={() => (draft.directHost = detectedMtprotoWhiteIP)}
							>
								{m.servers_ext_wiz_s3_tg_white_ip_pill({ ip: detectedMtprotoWhiteIP })}
							</button>
						{/if}
					</div>
				{/if}
			</div>
			<div class="field-block">
				<Input
					label={m.servers_ext_wiz_s3_direct_host()}
					help={mustSetDirectHost ? m.servers_ext_wiz_s3_tg_direct_only_hint() : m.servers_ext_wiz_s3_direct_host_hint()}
					error={isDirectHostCloudKeenDNS ? cloudHostError : undefined}
					spellcheck={false}
					fullWidth
					bind:value={draft.directHost}
					placeholder={detectedMtprotoDirectDomain ||
						detectedMtprotoWhiteIP ||
						(mustSetDirectHost ? m.servers_ext_wiz_s3_tg_direct_host_ph() : effectiveDirectHost)}
				/>
				{#if isDirectHostCloudKeenDNS}
					{#if onswitchtowebonly}
						<div>
							<Button variant="secondary" size="sm" onclick={onswitchtowebonly}>
								{m.servers_ext_wiz_s3_disable_mtproto_btn()}
							</Button>
						</div>
					{/if}
				{:else if keenDNSBaseDomain && !keenDNSBaseIsDirect}
					<div class="scheme-warn-note" style="margin-top: 2px;">
						<AlertTriangle size={14} />
						<span>
							{m.servers_ext_wiz_s3_tg_cloud_warn_before()} <strong class="mono">{keenDNSBaseDomain}</strong> {m.servers_ext_wiz_s3_tg_cloud_warn_after()}
						</span>
					</div>
				{/if}
			</div>

			<div class="field-block">
				{@render tlsField()}
			</div>
		</div>
	{/if}

	<button
		type="button"
		class="advanced-toggle"
		onclick={() => (showAdvancedAddresses = !showAdvancedAddresses)}
	>
		{#if showAdvancedAddresses}
			<ChevronUp size={15} />
		{:else}
			<ChevronDown size={15} />
		{/if}
		<span>{m.servers_ext_wiz_s3_advanced()}</span>
	</button>
	<!-- Поля свёрнутого блока не видны — причина, по которой «Далее» закрыта, здесь. -->
	{#if !showAdvancedAddresses && wantTgDirect && isDirectPortInvalid}
		<span class="field-error" role="alert">
			{m.servers_ext_wiz_s3_direct_port()}: {directPortError}
		</span>
	{/if}
	{#if !showAdvancedAddresses && wantXray && !isRealityOnly && !isValidPort(draft.publicPort)}
		<span class="field-error" role="alert">
			{m.servers_ext_wiz_s3_public_port()}: {draft.publicPort ? m.servers_port_range({ min: '1', max: '65535' }) : m.servers_port_required()}
		</span>
	{/if}

	{#if showAdvancedAddresses}
		<div class="advanced-box">
			{#if wantXray}
				<div class="form-grid-2">
					<Input label={m.servers_ext_wiz_s3_vless_path()} spellcheck={false} fullWidth bind:value={draft.path} />
					<PortField label={m.servers_ext_wiz_s3_public_port()} bind:value={draft.publicPort} />
				</div>
			{/if}
			{#if wantTgDirect}
				<div class="form-grid-2">
					<PortField
						label={m.servers_ext_wiz_s3_direct_port()}
						min="1024"
						error={isDirectPortInvalid && draft.directPort ? directPortError : undefined}
						bind:value={draft.directPort}
					/>
				</div>
			{/if}
		</div>
	{/if}

	{#if usesReality}
		<div class="origin-box">
			<div class="origin-title">{m.servers_ext_wiz_s3_reality_parallel()}</div>
			<RealityFields
				rs={realityState}
				dispatcherPort={draft.dispatcherPort}
				bind:port={realityPort}
				bind:transport={realityTransport}
				bind:dest={realityDest}
				bind:serverName={realityServerName}
				bind:publicHost={realityPublicHost}
				cloudHostError={isRealityPublicHostCloudKeenDNS
					? m.servers_ext_wiz_s3_reality_cloud_host_error({
							domain: realityPublicHost.trim(),
						})
					: ''}
				publicHostRequiredHint={realityPublicHostRequired
					? m.servers_ext_wiz_s3_reality_public_host_required()
					: ''}
				onrefreshed={(fresh) => (realityState = fresh)}
			/>
		</div>
	{/if}
	{/if}
</div>

<style>
	.origin-header-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 10px;
		flex-wrap: wrap;
	}

	.pills-row {
		display: flex;
		gap: 6px;
		flex-wrap: wrap;
	}

	.pill-btn {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		max-width: 100%;
		padding: 5px 10px;
		border-radius: var(--radius-sm);
		border: 1px solid var(--color-border);
		background: var(--color-bg-secondary);
		color: var(--color-text-secondary);
		font-size: 12px;
		line-height: 1.35;
		text-align: left;
		overflow-wrap: anywhere;
		cursor: pointer;
		transition: border-color 0.15s, background 0.15s, color 0.15s;
	}

	.pill-btn:hover {
		border-color: var(--color-accent);
		color: var(--color-text-primary);
	}

	.pill-btn.active {
		border-color: var(--color-accent-border);
		background: var(--color-accent-tint);
		color: var(--color-accent);
		font-weight: 600;
	}

	.pill-btn.pill-warn {
		border-color: var(--color-warning-border);
		color: var(--color-warning);
	}

	.pill-btn.pill-warn:hover {
		border-color: var(--color-warning);
		background: var(--color-warning-tint);
		color: var(--color-warning);
	}

	.pill-btn.pill-warn.active {
		border-color: var(--color-warning);
		background: var(--color-warning-tint);
		color: var(--color-warning);
		font-weight: 600;
	}

	.field-error {
		font-size: 11.5px;
		color: var(--color-error);
		line-height: 1.4;
	}

	.scheme-warn-note {
		display: flex;
		align-items: flex-start;
		gap: 8px;
		font-size: 12px;
		line-height: 1.4;
		color: var(--color-warning);
	}

	.scheme-warn-note > :global(svg) {
		flex-shrink: 0;
		margin-top: 2px;
	}

	.scheme-warn-note > span {
		min-width: 0;
		flex: 1;
		overflow-wrap: anywhere;
	}

	.dual-cgnat-warn-box {
		display: flex;
		align-items: flex-start;
		gap: 8px;
		padding: 9px 11px;
		border-radius: var(--radius-sm);
		border: 1px solid var(--color-warning-border);
		background: var(--color-warning-tint);
		font-size: 12px;
		line-height: 1.45;
		color: var(--color-text-primary);
	}

	.dual-cgnat-warn-body {
		display: flex;
		flex-direction: column;
		gap: 8px;
		min-width: 0;
		flex: 1;
	}

	/* Длинная подпись на 360px шире блока. */
	.dual-cgnat-warn-body :global(button) {
		white-space: normal;
	}

	.advanced-box {
		padding: 12px;
		border-radius: var(--radius-sm);
		border: 1px solid var(--color-border);
		background: var(--color-bg-primary);
		display: flex;
		flex-direction: column;
		gap: 10px;
	}
</style>
