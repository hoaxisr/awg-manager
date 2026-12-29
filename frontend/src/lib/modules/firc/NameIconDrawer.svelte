<!-- «Название и значок» группы. -->
<script lang="ts">
	import { untrack } from 'svelte';
	import EditDrawer from '$lib/components/routing/EditDrawer.svelte';
	import IconPicker from '$lib/components/routing/IconPicker.svelte';
	import { Input } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { Group } from './groupTypes';

	interface Props {
		group: Group;
		ondone: (change: { name: string; icon: string }) => void;
		onclose: () => void;
	}

	let { group, ondone, onclose }: Props = $props();

	const start = untrack(() => group);
	let name = $state(start.name);
	let icon = $state(start.icon ?? '');
</script>

<EditDrawer
	title={m.m_firc_name_icon()}
	ready={name.trim() !== ''}
	touched={name !== start.name || icon !== (start.icon ?? '')}
	ondone={() => ondone({ name: name.trim(), icon })}
	{onclose}
>
	<IconPicker value={icon || undefined} onchange={(next) => (icon = next)}>
		<Input label={m.m_firc_new_name()} value={name} autofocus oninput={(v) => (name = v)} fullWidth />
	</IconPicker>
</EditDrawer>
