<!-- «Для кого»: все, только отмеченные или все, кроме отмеченных. -->
<script lang="ts">
	import { tick, untrack } from 'svelte';
	import { Button, FieldRow, Input, SegmentedControl } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import {
		deviceName,
		entryName,
		entryOfDevice,
		entryOfPolicy,
		matches,
		normalized,
		parseEntry,
		policyOf,
		type Audience,
		type AudienceDevice,
		type AudiencePolicy,
	} from '$lib/utils/audience';
	import DeviceChecklist from './DeviceChecklist.svelte';
	import EditDrawer from './EditDrawer.svelte';

	interface Props {
		open: boolean;
		value: Audience;
		devices: AudienceDevice[];
		policies: AudiencePolicy[];
		onsave: (value: Audience) => void;
		onclose: () => void;
	}

	let { open, value, devices, policies, onsave, onclose }: Props = $props();

	let start = $state.raw<string[]>([]);
	let mode = $state<Audience['mode']>('all');
	let entries = $state.raw<string[]>([]);
	/** Всё, что было отмечено с открытия: снятое остаётся на экране, его можно вернуть. */
	let seen = $state.raw<string[]>([]);
	let search = $state('');
	let byPolicy = $state(false);
	let byAddress = $state(false);
	let address = $state('');
	/** Адрес уже пытались добавить: в недописанном ошибку не ищем. */
	let tried = $state(false);

	const shown = $derived(devices.filter((d) => matches(d, search)));
	const own = $derived(devices.map(entryOfDevice));
	/** Без своей строки среди устройств и политик. */
	const others = $derived(seen.filter((e) => !own.includes(e) && !policyOf(e, policies)));
	const read = $derived(parseEntry(address));
	const typed = $derived(address.trim() !== '');
	/** Введённый, но не добавленный адрес тоже считается. */
	const result = $derived(normalized(read ? [...entries, read.value] : entries));

	const touched = $derived(mode !== value.mode || typed || entries.length !== start.length || entries.some((e) => !start.includes(e)));
	const ready = $derived(mode === 'all' || ((!typed || read !== null) && (mode === 'except' || result.length > 0)));

	const hasPolicy = (p: AudiencePolicy) => entries.some((e) => policyOf(e, policies) === p);
	const policiesShown = $derived(byPolicy || policies.some(hasPolicy));

	const deviceRows = $derived([
		...shown.map((d) => {
			const key = entryOfDevice(d);
			return { key, title: deviceName(d), note: d.online ? d.address : m.audience_offline(), checked: entries.includes(key), online: d.online };
		}),
		...others.map((key) => ({ key, title: entryName(key, devices, policies), checked: entries.includes(key) })),
	]);
	const policyRows = $derived(policies.map((p) => ({ key: p.name, title: p.title, note: m.audience_devices({ count: p.count }), checked: hasPolicy(p) })));

	function mark(entry: string, on: boolean) {
		entries = on ? [...entries, entry] : entries.filter((e) => e !== entry);
		seen = normalized([...seen, ...entries]);
	}

	let policyList = $state<HTMLElement>();
	/** Нажатой ссылки больше нет: фокус — на том, что она открыла. */
	async function showPolicies() {
		byPolicy = true;
		await tick();
		policyList?.querySelector('input')?.focus();
	}

	function markPolicy(p: AudiencePolicy, on: boolean) {
		byPolicy = true;
		entries = on ? [...entries, entryOfPolicy(p)] : entries.filter((e) => policyOf(e, policies) !== p);
	}

	let form = $state<HTMLFormElement>();
	async function addAddress(e: SubmitEvent) {
		e.preventDefault();
		tried = true;
		if (!read) {
			// Форма — последняя в прокрутке: ошибка появилась бы за краем.
			await tick();
			form?.scrollIntoView({ block: 'nearest' });
			return;
		}
		entries = result;
		seen = normalized([...seen, ...result]);
		address = '';
		tried = false;
	}

	// Каждое открытие — заново; перечитанное под открытым окном выбранного не затирает: важна лишь перемена `open`.
	const opened = $derived(open);
	$effect.pre(() => {
		if (opened) untrack(reset);
	});
	function reset() {
		start = entries = seen = normalized(value.entries);
		mode = value.mode;
		search = address = '';
		tried = byPolicy = byAddress = false;
	}

	const save = () => onsave(mode === 'all' || result.length === 0 ? { mode: 'all', entries: [] } : { mode, entries: result });
</script>

{#if open}
	<EditDrawer title={m.audience_title()} {ready} {touched} ondone={save} {onclose}>
		<SegmentedControl
			ariaLabel={m.audience_title()}
			value={mode}
			options={[
				{ value: 'all', label: m.audience_all() },
				{ value: 'only', label: m.audience_only() },
				{ value: 'except', label: m.audience_except() },
			]}
			onchange={(next) => (mode = next)}
			fullWidth
		/>
		{#if mode !== 'all'}
			<DeviceChecklist rows={deviceRows} onmark={mark} {search} onsearch={(v) => (search = v)} nothing={shown.length === 0 && !!search.trim()} />
		{/if}
		<p>{mode === 'only' ? (result.length > 0 ? m.audience_new_out() : m.audience_none()) : m.audience_new_in()}</p>
		{#if mode !== 'all'}
			{#if policiesShown}
				<div bind:this={policyList} role="group" aria-label={m.audience_policies()}>
					<h3>{m.audience_policies()}</h3>
					<DeviceChecklist rows={policyRows} onmark={(name, on) => markPolicy(policies.find((p) => p.name === name)!, on)} />
				</div>
			{/if}
			{#if byAddress}
				<FieldRow bind:element={form} onsubmit={addAddress}>
					<Input
						label={m.audience_address()}
						value={address}
						error={tried && typed && !read ? m.audience_address_bad() : undefined}
						oninput={(v) => (address = v)}
						onblur={() => (tried = typed)}
						spellcheck={false}
						autofocus
						fullWidth
					/>
					<Button size="md" type="submit" disabled={!typed}>{m.common_add()}</Button>
				</FieldRow>
			{/if}
			{#if !byAddress || (!policiesShown && policies.length > 0)}
				<div class="kv-links">
					{#if !policiesShown && policies.length > 0}<Button variant="link" onclick={showPolicies}>{m.audience_by_policy()}</Button>{/if}
					{#if !byAddress}<Button variant="link" onclick={() => (byAddress = true)}>{m.audience_by_address()}</Button>{/if}
				</div>
			{/if}
		{/if}
	</EditDrawer>
{/if}

<style>
	p {
		margin: 0;
		font-size: 13px;
		color: var(--color-text-secondary);
	}

	h3 {
		margin: 0 0 6px;
		font-size: 15px;
		font-weight: 500;
	}
</style>
