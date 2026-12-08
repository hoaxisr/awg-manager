<script lang="ts">
	import { m } from '$lib/i18n';

	interface Props {
		content?: string;
		installUrl?: string;
	}
	let { content = $bindable(''), installUrl = $bindable('') }: Props = $props();
</script>

<div class="flex flex-col gap-1.5">
	<label class="field-label" for="obf-install-url">{m.tunnel_edit_obf_install_url()}</label>
	<input
		id="obf-install-url"
		class="field-input"
		type="url"
		placeholder="https://panel.example/api/install/<token>"
		bind:value={installUrl}
	>
	<p class="form-hint">
		{m.tunnel_edit_obf_install_hint()}
	</p>
</div>
<div class="flex flex-col gap-1.5">
	<label class="field-label" for="obf-content">
		{m.tunnel_edit_obf_or_conf()}
	</label>
	<textarea id="obf-content" class="field-textarea" rows="10" bind:value={content}></textarea>
</div>
