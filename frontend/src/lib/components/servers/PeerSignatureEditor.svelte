<script lang="ts">
	import { m } from '$lib/i18n';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { Button, Dropdown, type DropdownOption } from '$lib/components/ui';
	import {
		protocols,
		calcTotalChars,
		MAX_SIGNATURE_CHARS,
		signatureHostPresetOptions,
		resolveSignatureGenerateOptions,
		type ProtocolKey,
		type SignatureHostPreset,
		type SignaturePackets,
	} from '$lib/utils/protocols';

	const FIELDS = ['i1', 'i2', 'i3', 'i4', 'i5'] as const;

	type ProfileValue = ProtocolKey | '';

	interface Props {
		profile: ProfileValue;
		packets: SignaturePackets;
		onchange: (next: { profile: ProfileValue; packets: SignaturePackets }) => void;
	}

	let { profile, packets, onchange }: Props = $props();

	let generating = $state(false);
	let hostPreset = $state<SignatureHostPreset>('default');
	let customDomainInput = $state('');
	// Выбор в выпадашке — «чем генерировать», он локальный. Наружу профиль
	// уходит только вместе с байтами: из «Сгенерировать» (профиль описывает
	// пакеты) или пустым при правке руками (байты больше не из профиля).
	// svelte-ignore state_referenced_locally — начальное значение, дальше выбор за пользователем
	let selected = $state<ProfileValue>(profile);

	const options = $derived<DropdownOption<ProfileValue>[]>([
		// Пустой профиль показываем, только пока он выбран: сигнатура пришла
		// от старого сервера или набрана руками — профиля у неё нет.
		...(selected === '' ? [{ value: '' as ProfileValue, label: m.servers_sig_not_set() }] : []),
		...Object.entries(protocols).map(([key, proto]) => ({
			value: key as ProfileValue,
			label: proto.name,
			description: proto.description,
		})),
	]);

	const totalChars = $derived(calcTotalChars(packets));
	const overLimit = $derived(totalChars > MAX_SIGNATURE_CHARS);

	async function handleGenerate() {
		const target: ProtocolKey = selected === '' ? 'quic_initial' : selected;
		const resolved = resolveSignatureGenerateOptions(hostPreset, customDomainInput);
		if (!resolved.ok) {
			notifications.error(resolved.error);
			return;
		}
		generating = true;
		try {
			const res = resolved.opts
				? await api.generateSignature(target, resolved.opts)
				: await api.generateSignature(target);
			selected = target;
			onchange({
				profile: target,
				packets: { i1: res.packets.i1, i2: res.packets.i2, i3: res.packets.i3, i4: res.packets.i4, i5: res.packets.i5 },
			});
			notifications.success(
				res.domain
					? m.servers_sig_generated_domain({ name: protocols[target].name, domain: res.domain })
					: m.servers_sig_generated({ name: protocols[target].name }),
			);
		} catch (e) {
			notifyActionFailure(m.servers_sig_generate_failed(), e);
		} finally {
			generating = false;
		}
	}
</script>

<section class="peer-signature">
	<span class="section-title">{m.servers_sig_title()}</span>
	<p class="section-desc">
		{m.servers_sig_desc()}
	</p>

	<div class="generate-row">
		<div class="profile-select">
			<Dropdown value={selected} {options} fullWidth onchange={(v) => (selected = v)} />
		</div>
		<Button variant="secondary" size="sm" onclick={handleGenerate} disabled={generating} loading={generating}>
			{m.common_generate()}
		</Button>
	</div>
	<Dropdown
		value={hostPreset}
		options={signatureHostPresetOptions()}
		fullWidth
		onchange={(v) => (hostPreset = v)}
	/>
	{#if hostPreset === 'custom'}
		<input
			type="text"
			class="sig-input"
			bind:value={customDomainInput}
			placeholder={m.protocols_custom_domain_placeholder()}
			disabled={generating}
		/>
	{/if}

	<div class="signature-fields">
		{#each FIELDS as field (field)}
			<div class="form-group">
				<label class="sig-label" for={`peer-sig-${field}`}>{field.toUpperCase()}</label>
				<input
					type="text"
					id={`peer-sig-${field}`}
					class="sig-input"
					value={packets[field]}
					oninput={(e) => onchange({ profile: '', packets: { ...packets, [field]: e.currentTarget.value } })}
				/>
			</div>
		{/each}
	</div>

	<div class="size-indicator" class:over-limit={overLimit}>
		{m.servers_sig_size({ count: totalChars, max: MAX_SIGNATURE_CHARS })}
	</div>
</section>

<style>
	.peer-signature {
		display: flex;
		flex-direction: column;
		gap: 0.5rem;
		padding-top: 0.75rem;
		border-top: 1px solid var(--border);
	}

	.section-title {
		font-size: 0.8125rem;
		font-weight: 600;
		color: var(--text-primary);
	}

	.section-desc {
		margin: 0;
		font-size: 0.6875rem;
		color: var(--text-muted);
	}

	.generate-row {
		display: flex;
		align-items: center;
		gap: 0.5rem;
	}

	.profile-select {
		flex: 1;
		min-width: 0;
	}

	.signature-fields {
		display: flex;
		flex-direction: column;
		gap: 0.5rem;
	}

	.form-group {
		display: flex;
		align-items: center;
		gap: 0.5rem;
	}

	.sig-label {
		width: 1.75rem;
		font-size: 0.75rem;
		font-weight: 500;
		color: var(--text-secondary);
	}

	.sig-input {
		flex: 1;
		min-width: 0;
		padding: 6px 10px;
		font-size: 12px;
		font-family: var(--font-mono, monospace);
		background: var(--bg-primary);
		border: 1px solid var(--border);
		border-radius: 6px;
		color: var(--text-primary);
	}

	.sig-input:focus {
		outline: none;
		border-color: var(--accent);
	}

	.size-indicator {
		font-size: 0.6875rem;
		color: var(--text-muted);
	}

	.size-indicator.over-limit {
		color: var(--error, #ef4444);
		font-weight: 600;
	}
</style>
