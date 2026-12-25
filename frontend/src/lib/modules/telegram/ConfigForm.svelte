<script lang="ts">
	import { untrack } from 'svelte';
	import { m } from '$lib/i18n';
	import { Button, Card } from '$lib/components/ui';
	import type { ConfigPatch, TelegramConfig } from './api';
	import {
		CARRIER_VALUES,
		PRESET_VALUES,
		SCENARIO_VALUES,
		blankEndpoint,
		blankUpstream,
		buildConfigPatch,
		carrierLabel,
		configFormEquals,
		emptyConfigForm,
		formFromConfig,
		presetDefaultCarrier,
		presetLabel,
		scenarioLabel,
		type ConfigForm,
		type FormIssue,
	} from './logic';

	interface Props {
		config: TelegramConfig | null;
		saving: boolean;
		error: string;
		notice: string;
		resetVersion?: number;
		onSave: (patch: ConfigPatch) => Promise<boolean>;
	}

	let { config, saving, error, notice, resetVersion = 0, onSave }: Props = $props();

	let form = $state<ConfigForm>(emptyConfigForm());
	let localError = $state('');
	// Последний снимок сервера, с которым форма была синхронизирована:
	// несохранённый черновик при перечитывании по SSE не затирается (MODULES.md §6).
	let syncedSnapshot: ConfigForm | null = null;
	let lastResetVersion = 0;

	function syncFromServer(next: TelegramConfig) {
		form = formFromConfig(next);
		syncedSnapshot = formFromConfig(next);
		localError = '';
	}

	$effect(() => {
		const next = config;
		const rev = resetVersion;
		if (!next) return;
		untrack(() => {
			const resetTriggered = rev !== lastResetVersion;
			lastResetVersion = rev;
			if (syncedSnapshot === null || resetTriggered || configFormEquals(form, syncedSnapshot)) {
				syncFromServer(next);
			}
		});
	});

	function issueText(issue: FormIssue): string {
		return issue.code === 'invalid_weight'
			? m.m_telegram_engine_error_weight()
			: m.m_telegram_engine_error_port();
	}

	function onPresetChange() {
		const carrier = presetDefaultCarrier(form.networkPreset);
		if (carrier !== null) form.carrierMode = carrier;
	}

	function addEndpoint() {
		form.endpoints = [...form.endpoints, blankEndpoint(form.endpoints.length)];
	}

	function removeEndpoint(index: number) {
		form.endpoints = form.endpoints.filter((_, i) => i !== index);
	}

	function addUpstream() {
		form.upstreams = [...form.upstreams, blankUpstream(form.upstreams.length)];
	}

	function removeUpstream(index: number) {
		form.upstreams = form.upstreams.filter((_, i) => i !== index);
	}

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		if (saving || !config) return;
		localError = '';
		const { patch, issues } = buildConfigPatch(form, config);
		if (issues.length > 0) {
			localError = issueText(issues[0]);
			return;
		}
		const ok = await onSave(patch);
		if (ok && config) {
			syncFromServer(config);
			return;
		}
		// Секрет не задерживается в форме: после любой попытки его нужно ввести заново.
		form.secret = '';
		localError = '';
	}
</script>

<Card>
	<form class="flex flex-col gap-4" onsubmit={submit}>
		<h2 class="text-lg font-semibold">{m.m_telegram_engine_config_title()}</h2>
		{#if error}
			<p class="text-error" role="alert">{error}</p>
		{/if}
		{#if notice}
			<p role="status">{notice}</p>
		{/if}
		{#if localError}
			<p class="text-error" role="alert">{localError}</p>
		{/if}

		<fieldset class="flex flex-col gap-3" disabled={saving || !config}>
			<legend class="font-medium">{m.m_telegram_engine_mtproto_title()}</legend>
			<label class="flex items-center gap-2">
				<input type="checkbox" bind:checked={form.enabled} />
				<span>{m.m_telegram_engine_config_enabled()}</span>
			</label>
			<label class="flex flex-col gap-1">
				<span>{m.m_telegram_engine_config_scenario()}</span>
				<select bind:value={form.scenario}>
					{#each SCENARIO_VALUES as value (value)}
						<option {value}>{scenarioLabel(value)}</option>
					{/each}
				</select>
			</label>
			<div class="grid gap-3 sm:grid-cols-2">
				<label class="flex flex-col gap-1">
					<span>{m.m_telegram_engine_config_direct_host()}</span>
					<input type="text" autocomplete="off" bind:value={form.directHost} />
				</label>
				<label class="flex flex-col gap-1">
					<span>{m.m_telegram_engine_config_direct_port()}</span>
					<input type="text" inputmode="numeric" bind:value={form.directPort} />
				</label>
				<label class="flex flex-col gap-1">
					<span>{m.m_telegram_engine_config_tls_domain()}</span>
					<input type="text" autocomplete="off" bind:value={form.tlsDomain} />
				</label>
				<label class="flex flex-col gap-1">
					<span>{m.m_telegram_engine_config_backend()}</span>
					<input type="text" autocomplete="off" bind:value={form.backend} />
				</label>
			</div>
			<p class="text-sm opacity-70">{m.m_telegram_engine_config_direct_host_hint()}</p>
			<div class="flex flex-col gap-1">
				<label for="telegram-config-secret">{m.m_telegram_engine_config_secret()}</label>
				<input
					id="telegram-config-secret"
					type="password"
					autocomplete="new-password"
					placeholder={m.m_telegram_engine_secret_keep_placeholder()}
					bind:value={form.secret}
				/>
				{#if config?.secretMasked}
					<span class="text-sm opacity-70">{m.m_telegram_engine_secret_masked()}: {config.secretMasked}</span>
				{/if}
			</div>
		</fieldset>

		<fieldset class="flex flex-col gap-3" disabled={saving || !config}>
			<legend class="font-medium">{m.m_telegram_engine_tproxy_title()}</legend>
			<div class="grid gap-3 sm:grid-cols-2">
				<label class="flex flex-col gap-1">
					<span>{m.m_telegram_engine_config_network_preset()}</span>
					<select bind:value={form.networkPreset} onchange={onPresetChange}>
						<option value="">{presetLabel('')}</option>
						{#each PRESET_VALUES as value (value)}
							<option {value}>{presetLabel(value)}</option>
						{/each}
					</select>
				</label>
				<label class="flex flex-col gap-1">
					<span>{m.m_telegram_engine_config_carrier_mode()}</span>
					<select bind:value={form.carrierMode}>
						{#each CARRIER_VALUES as value (value)}
							<option {value}>{carrierLabel(value)}</option>
						{/each}
					</select>
				</label>
				<label class="flex flex-col gap-1">
					<span>{m.m_telegram_engine_config_listen_port()}</span>
					<input type="text" inputmode="numeric" bind:value={form.listenPort} />
				</label>
				<label class="flex flex-col gap-1">
					<span>{m.m_telegram_engine_config_admin_port()}</span>
					<input type="text" inputmode="numeric" bind:value={form.adminPort} />
				</label>
				<label class="flex flex-col gap-1">
					<span>{m.m_telegram_engine_config_public_hostname()}</span>
					<input type="text" autocomplete="off" bind:value={form.publicHostname} />
				</label>
				<label class="flex flex-col gap-1">
					<span>{m.m_telegram_engine_config_upstream_device()}</span>
					<input type="text" autocomplete="off" bind:value={form.upstreamDevice} />
				</label>
				<label class="flex flex-col gap-1">
					<span>{m.m_telegram_engine_config_cover_upstream()}</span>
					<input type="text" autocomplete="off" bind:value={form.coverUpstream} />
				</label>
			</div>

			<div class="flex flex-col gap-2">
				<div class="flex items-center justify-between gap-2">
					<h3 class="font-medium">{m.m_telegram_engine_endpoints_title()}</h3>
					<Button type="button" onclick={addEndpoint}>{m.m_telegram_engine_endpoint_add()}</Button>
				</div>
				{#if form.endpoints.length === 0}
					<p class="text-sm opacity-70">{m.m_telegram_engine_endpoints_empty()}</p>
				{/if}
				{#each form.endpoints as ep, i (i)}
					<div class="flex flex-col gap-2 rounded border p-3">
						<div class="flex items-center justify-between gap-2">
							<span class="text-sm font-medium">{ep.id || m.m_telegram_engine_endpoint_new()}</span>
							<Button type="button" onclick={() => removeEndpoint(i)}>
								{m.m_telegram_engine_remove()}
							</Button>
						</div>
						<div class="grid gap-3 sm:grid-cols-2">
							<label class="flex flex-col gap-1">
								<span>{m.m_telegram_engine_endpoint_id()}</span>
								<input type="text" autocomplete="off" bind:value={ep.id} />
							</label>
							<label class="flex flex-col gap-1">
								<span>{m.m_telegram_engine_endpoint_hostname()}</span>
								<input type="text" autocomplete="off" bind:value={ep.hostname} />
							</label>
							<label class="flex flex-col gap-1">
								<span>{m.m_telegram_engine_endpoint_listen_port()}</span>
								<input type="text" inputmode="numeric" bind:value={ep.listenPort} />
							</label>
							<label class="flex flex-col gap-1">
								<span>{m.m_telegram_engine_endpoint_admin_port()}</span>
								<input type="text" inputmode="numeric" bind:value={ep.adminPort} />
							</label>
							<label class="flex flex-col gap-1">
								<span>{m.m_telegram_engine_endpoint_description()}</span>
								<input type="text" bind:value={ep.description} />
							</label>
							<label class="flex flex-col gap-1">
								<span>{m.m_telegram_engine_endpoint_preset()}</span>
								<select bind:value={ep.preset}>
									<option value="">{presetLabel('')}</option>
									{#each PRESET_VALUES as value (value)}
										<option {value}>{presetLabel(value)}</option>
									{/each}
								</select>
							</label>
							<label class="flex flex-col gap-1">
								<span>{m.m_telegram_engine_endpoint_carrier_mode()}</span>
								<select bind:value={ep.carrierMode}>
									<option value="">{m.m_telegram_engine_carrier_default()}</option>
									{#each CARRIER_VALUES as value (value)}
										<option {value}>{carrierLabel(value)}</option>
									{/each}
								</select>
							</label>
							<label class="flex flex-col gap-1">
								<span>{m.m_telegram_engine_endpoint_public_upstream()}</span>
								<input type="text" autocomplete="off" bind:value={ep.publicUpstream} />
							</label>
							<label class="flex flex-col gap-1">
								<span>{m.m_telegram_engine_endpoint_base_path()}</span>
								<input type="text" autocomplete="off" bind:value={ep.basePath} />
							</label>
						</div>
						<div class="flex flex-wrap gap-3">
							<label class="flex items-center gap-2">
								<input type="checkbox" bind:checked={ep.enabled} />
								<span>{m.m_telegram_engine_endpoint_enabled()}</span>
							</label>
							<label class="flex items-center gap-2">
								<input type="checkbox" bind:checked={ep.isCdn} />
								<span>{m.m_telegram_engine_endpoint_is_cdn()}</span>
							</label>
							<label class="flex items-center gap-2">
								<input type="checkbox" bind:checked={ep.externalBackend} />
								<span>{m.m_telegram_engine_endpoint_external_backend()}</span>
							</label>
						</div>
					</div>
				{/each}
			</div>

			<div class="flex flex-col gap-2">
				<div class="flex items-center justify-between gap-2">
					<h3 class="font-medium">{m.m_telegram_engine_upstreams_title()}</h3>
					<Button type="button" onclick={addUpstream}>{m.m_telegram_engine_upstream_add()}</Button>
				</div>
				{#if form.upstreams.length === 0}
					<p class="text-sm opacity-70">{m.m_telegram_engine_upstreams_empty()}</p>
				{/if}
				{#each form.upstreams as up, i (i)}
					<div class="flex flex-col gap-2 rounded border p-3">
						<div class="flex items-center justify-between gap-2">
							<span class="text-sm font-medium">{up.id || m.m_telegram_engine_upstream_new()}</span>
							<Button type="button" onclick={() => removeUpstream(i)}>
								{m.m_telegram_engine_remove()}
							</Button>
						</div>
						<div class="grid gap-3 sm:grid-cols-2">
							<label class="flex flex-col gap-1">
								<span>{m.m_telegram_engine_upstream_id()}</span>
								<input type="text" autocomplete="off" bind:value={up.id} />
							</label>
							<label class="flex flex-col gap-1">
								<span>{m.m_telegram_engine_upstream_kind()}</span>
								<select bind:value={up.kind}>
									<option value="direct">{m.m_telegram_engine_upstream_kind_direct()}</option>
									<option value="socks5">SOCKS5</option>
								</select>
							</label>
							<label class="flex flex-col gap-1">
								<span>{m.m_telegram_engine_upstream_device()}</span>
								<input type="text" autocomplete="off" bind:value={up.device} />
							</label>
							<label class="flex flex-col gap-1">
								<span>{m.m_telegram_engine_upstream_address()}</span>
								<input type="text" autocomplete="off" bind:value={up.address} />
							</label>
							<label class="flex flex-col gap-1">
								<span>{m.m_telegram_engine_upstream_username()}</span>
								<input type="text" autocomplete="off" bind:value={up.username} />
							</label>
							<label class="flex flex-col gap-1">
								<span>{m.m_telegram_engine_upstream_password()}</span>
								<input
									type="password"
									autocomplete="new-password"
									placeholder={up.passwordSet
										? m.m_telegram_engine_password_saved()
										: m.m_telegram_engine_password_placeholder()}
									bind:value={up.password}
								/>
							</label>
							<label class="flex flex-col gap-1">
								<span>{m.m_telegram_engine_upstream_weight()}</span>
								<input type="text" inputmode="numeric" bind:value={up.weight} />
							</label>
						</div>
						<label class="flex items-center gap-2">
							<input type="checkbox" bind:checked={up.enabled} />
							<span>{m.m_telegram_engine_upstream_enabled()}</span>
						</label>
					</div>
				{/each}
			</div>
		</fieldset>

		<Button type="submit" loading={saving} disabled={saving || !config}>
			{m.m_telegram_engine_save()}
		</Button>
	</form>
</Card>
