<script lang="ts">
import {
	CheckCircle2,
	Copy,
	ExternalLink,
	type IconComponent,
	TriangleAlert,
	X,
} from "@recast/icons";
import { Button } from "@recast/ui/button";
import { cn } from "@recast/ui/utils";
import type { Snippet } from "svelte";
import { copyLink, openExternal } from "$lib/links";

interface Props {
	status: string;
	/** Pulses while uploading. */
	icon: IconComponent;
	title: string;
	fileName: string;
	error?: string | null;
	openTitle: string;
	onOpen: () => void;
	onDismiss: () => void;
	/** Finished link, shown with Copy / Open once complete. */
	link?: string | null;
	linkOpenLabel: string;
	linkCopiedMessage: string;
	/** Progress UI while uploading. */
	progress: Snippet;
}

let {
	status,
	icon: Icon,
	title,
	fileName,
	error,
	openTitle,
	onOpen,
	onDismiss,
	link,
	linkOpenLabel,
	linkCopiedMessage,
	progress,
}: Props = $props();
</script>

<!-- The info area is the click target that reopens the dialog; the action buttons are siblings, so no interactive control is nested inside another. -->
<div class="flex flex-col gap-2 px-3 py-2.5">
	<div class="flex items-start gap-2.5">
		<button
			type="button"
			title={openTitle}
			onclick={onOpen}
			class="-my-1 flex min-w-0 flex-1 items-start gap-2.5 rounded-md py-1 text-left outline-none transition-colors hover:bg-foreground/3 focus-visible:bg-foreground/3"
		>
			<span
				class={cn(
					"grid size-7 shrink-0 place-items-center rounded-lg",
					status === "error"
						? "bg-destructive/10 text-destructive"
						: status === "complete"
							? "bg-success/10 text-success"
							: "bg-primary/10 text-primary",
				)}
			>
				{#if status === "uploading"}
					<Icon class="size-3.5 motion-safe:animate-pulse" />
				{:else if status === "complete"}
					<CheckCircle2 class="size-3.5" />
				{:else}
					<TriangleAlert class="size-3.5" />
				{/if}
			</span>
			<div class="min-w-0 flex-1">
				<p class="text-[12px] font-semibold leading-tight text-foreground">{title}</p>
				<p class="mt-0.5 truncate text-[11px] text-muted-foreground" title={fileName}>
					{status === "error" && error ? error : fileName}
				</p>
			</div>
		</button>
		<button
			type="button"
			class="-mr-1 -mt-0.5 shrink-0 rounded-md p-1 text-muted-foreground/60 transition-colors hover:bg-foreground/5 hover:text-foreground"
			aria-label="Dismiss"
			onclick={onDismiss}
		>
			<X class="size-3.5" />
		</button>
	</div>
	{#if status === "uploading"}
		{@render progress()}
	{:else if status === "complete" && link}
		{@const url = link}
		<div class="flex items-center justify-end gap-1.5">
			<Button size="xs" variant="ghost" class="h-7 gap-1.5" onclick={() => copyLink(url, linkCopiedMessage)}>
				<Copy class="size-3" /> Copy link
			</Button>
			<Button size="xs" class="h-7 gap-1.5" onclick={() => openExternal(url)}>
				<ExternalLink class="size-3" /> {linkOpenLabel}
			</Button>
		</div>
	{/if}
</div>
