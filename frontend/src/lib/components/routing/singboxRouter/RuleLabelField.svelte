<!-- Название правила — одно поле для всех форм, где правило создают или правят. -->
<script lang="ts">
	import { m } from '$lib/i18n';
	import { Input } from '$lib/components/ui';

	interface Props {
		value: string;
		/** Создаётся сразу несколько правил — одно название им не дать. */
		many?: boolean;
	}
	let { value = $bindable(), many = false }: Props = $props();
</script>

<Input
	bind:value
	label={m.routing_singbox_rule_label_field()}
	placeholder={m.routing_singbox_rule_label_placeholder()}
	hint={many ? m.routing_singbox_rule_label_many() : m.routing_singbox_rule_label_hint()}
	maxlength={128}
	disabled={many}
	fullWidth
/>
