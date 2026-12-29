<!-- «Название и значок» того, что называют сами: группы, прокси. -->
<script lang="ts">
	import { untrack } from 'svelte';
	import { Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import EditDrawer from './EditDrawer.svelte';
	import IconPicker from './IconPicker.svelte';

	interface Props {
		name: string;
		icon: string | null | undefined;
		ondone: (change: { name: string; icon: string }) => void;
		onclose: () => void;
	}

	let { name: given, icon: givenIcon, ondone, onclose }: Props = $props();

	const start = untrack(() => ({ name: given, icon: givenIcon ?? '' }));
	let name = $state(start.name);
	let icon = $state(start.icon);
</script>

<EditDrawer
	title={m.m_proxy_name_icon()}
	ready={name.trim() !== ''}
	touched={name !== start.name || icon !== start.icon}
	ondone={() => ondone({ name: name.trim(), icon })}
	{onclose}
>
	<IconPicker value={icon || undefined} onchange={(next) => (icon = next)}>
		<Input label={m.m_proxy_new_name()} value={name} autofocus oninput={(v) => (name = v)} fullWidth />
	</IconPicker>
</EditDrawer>
