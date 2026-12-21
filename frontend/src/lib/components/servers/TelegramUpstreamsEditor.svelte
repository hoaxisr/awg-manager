<script lang="ts">
	// Вышестоящие каналы Telegram: direct через интерфейс или SOCKS5, вес и
	// включение. Правит черновик владельца (bind:upstreams); сохраняет владелец.
	import { m } from '$lib/i18n';
	import type { TelegramUpstream } from '$lib/types';
	import { Dropdown, Input, Toggle, type DropdownOption } from '$lib/components/ui';
	import type { EgressChoice } from './telegram-proxy/tgProxyModel';

	interface Props {
		upstreams: TelegramUpstream[];
		egressOptions: EgressChoice[];
		disabled?: boolean;
	}

	let { upstreams = $bindable([]), egressOptions, disabled = false }: Props = $props();

	const CUSTOM = '__custom__';
	type Kind = TelegramUpstream['type'];

	// Строки, где интерфейс вводят руками, даже если введённое есть в списке.
	let customIds = $state<Record<string, boolean>>({});

	const typeOptions = $derived<DropdownOption<Kind>[]>([
		{ value: 'direct', label: m.tg_upstreams_type_direct() },
		{ value: 'socks5', label: m.tg_upstreams_type_socks5() },
	]);
	const ifaceOptions = $derived<DropdownOption[]>([
		...egressOptions.map((o) => ({ value: o.value, label: o.label })),
		{ value: CUSTOM, label: m.tg_upstreams_iface_custom() },
	]);

	function known(dev?: string): boolean {
		const d = (dev || '').trim();
		return !d || d === 'direct' || egressOptions.some((o) => o.value === d);
	}

	const isCustom = (u: TelegramUpstream) => Boolean(customIds[u.id]) || !known(u.device);

	function add(): void {
		upstreams = [
			...upstreams,
			{
				id: `up-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 5)}`,
				type: 'direct',
				device: 'direct',
				weight: 1,
				enabled: true,
			},
		];
	}

	function remove(idx: number): void {
		if (upstreams.length > 1) upstreams = upstreams.filter((_, i) => i !== idx);
	}

	// Адрес SOCKS5 не подставляем: пустое поле с примером в placeholder,
	// пустой адрес не пройдёт проверку перед сохранением.
	function setType(u: TelegramUpstream, next: Kind): void {
		u.type = next;
		if (next === 'direct') u.device = u.device || 'direct';
	}

	function setIface(u: TelegramUpstream, v: string): void {
		if (v === CUSTOM) {
			customIds = { ...customIds, [u.id]: true };
			if (!u.device || u.device === 'direct') u.device = '';
		} else {
			u.device = v;
		}
	}

	function backToList(u: TelegramUpstream): void {
		customIds = { ...customIds, [u.id]: false };
		if (!known(u.device)) u.device = egressOptions[0]?.value || 'direct';
	}

	function setWeight(u: TelegramUpstream, v: string): void {
		const n = Number(v);
		u.weight = Number.isFinite(n) && n >= 1 ? Math.min(65535, Math.floor(n)) : 1;
	}
</script>

<p class="kv-desc">{m.tg_upstreams_hint()}</p>

{#each upstreams as u, idx (u.id || idx)}
	<div class="upstream" class:off={!u.enabled}>
		<div class="upstream-head">
			<Toggle
				size="sm"
				checked={u.enabled}
				{disabled}
				ariaLabel={m.tg_upstreams_enabled()}
				onchange={(v) => (u.enabled = v)}
			/>
			<b>{m.tg_upstreams_row({ n: idx + 1 })}</b>
			{#if upstreams.length > 1}
				<button type="button" class="kv-link kv-link-danger" {disabled} onclick={() => remove(idx)}>
					{m.tg_upstreams_remove_aria()}
				</button>
			{/if}
		</div>
		<div class="upstream-grid">
			<Dropdown
				label={m.tg_upstreams_type_label()}
				value={u.type}
				options={typeOptions}
				{disabled}
				fullWidth
				onchange={(v) => setType(u, v)}
			/>
			<Input
				label={m.tg_upstreams_weight_label()}
				type="number"
				min="1"
				max="65535"
				value={String(u.weight || 1)}
				{disabled}
				fullWidth
				oninput={(v) => setWeight(u, v)}
			/>
		</div>
		{#if u.type === 'socks5'}
			<Input
				label={m.tg_upstreams_socks_addr_label()}
				placeholder={m.tg_upstreams_socks_addr_placeholder()}
				spellcheck={false}
				{disabled}
				fullWidth
				value={u.address ?? ''}
				oninput={(v) => (u.address = v)}
			/>
			<div class="upstream-grid">
				<Input
					label={m.tg_upstreams_socks_user_label()}
					placeholder={m.tg_upstreams_socks_user_placeholder()}
					autocomplete="off"
					{disabled}
					fullWidth
					value={u.username ?? ''}
					oninput={(v) => (u.username = v)}
				/>
				<Input
					label={m.tg_upstreams_socks_pass_label()}
					type="password"
					autocomplete="new-password"
					placeholder={u.password_set ? m.tg_upstreams_socks_pass_saved_placeholder() : m.tg_upstreams_socks_pass_placeholder()}
					{disabled}
					fullWidth
					value={u.password ?? ''}
					oninput={(v) => (u.password = v)}
				/>
			</div>
		{:else if isCustom(u)}
			<Input
				label={m.tg_upstreams_iface_label()}
				placeholder="nwg1"
				spellcheck={false}
				{disabled}
				fullWidth
				value={u.device ?? ''}
				oninput={(v) => (u.device = v)}
			/>
			<button type="button" class="kv-link upstream-back" {disabled} onclick={() => backToList(u)}>
				{m.tg_upstreams_iface_list()}
			</button>
		{:else}
			<Dropdown
				label={m.tg_upstreams_iface_label()}
				value={u.device || 'direct'}
				options={ifaceOptions}
				{disabled}
				fullWidth
				onchange={(v) => setIface(u, v)}
			/>
		{/if}
	</div>
{/each}

<button type="button" class="kv-link upstream-add" {disabled} onclick={add}>{m.tg_upstreams_add()}</button>

<style>
	.upstream {
		display: flex;
		flex-direction: column;
		gap: 12px;
		padding-top: 12px;
		border-top: 1px solid var(--color-border);
	}
	.upstream.off {
		opacity: 0.7;
	}
	.upstream-head {
		display: flex;
		align-items: center;
		gap: 10px;
	}
	.upstream-head b {
		flex: 1;
		font-weight: 600;
		color: var(--color-text-primary);
	}
	.upstream-grid {
		display: grid;
		grid-template-columns: 2fr 1fr;
		gap: 12px;
	}
	.upstream-back,
	.upstream-add {
		align-self: flex-start;
	}
	@media (max-width: 760px) {
		.upstream-grid {
			grid-template-columns: minmax(0, 1fr);
		}
	}
</style>
