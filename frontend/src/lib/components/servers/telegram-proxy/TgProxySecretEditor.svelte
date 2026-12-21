<script lang="ts">
	// Поле хеша / базового секрета пользователя с «Сгенерировать» и «Сохранить».
	import { m } from '$lib/i18n';
	import { Button, Input } from '$lib/components/ui';

	interface Props {
		value: string;
		saving: boolean;
		onregenerate: () => void;
		onsave: () => void;
	}

	let { value = $bindable(''), saving, onregenerate, onsave }: Props = $props();
</script>

<Input
	label={m.tg_user_secret_base_label()}
	help={m.tg_user_secret_hint()}
	placeholder={m.tg_user_secret_placeholder()}
	spellcheck={false}
	disabled={saving}
	fullWidth
	bind:value
/>
<div class="kv-actions">
	<Button size="sm" variant="secondary" onclick={onregenerate} disabled={saving}>{m.tg_user_secret_generate()}</Button>
	<Button size="sm" onclick={onsave} disabled={saving}>{m.tg_user_secret_save()}</Button>
</div>
