import type { PartnerActivity } from "../partnerActivity";
import PartnerActivityTimeline from "./PartnerActivityTimeline";

/** Built-in and ACP output share Markdown, streaming and connected activity layout. */
export function PartnerResponse({ activity, text, streaming = false }: { activity?: PartnerActivity; text?: string; streaming?: boolean }) {
  const entries = activity?.entries ?? [];
  return <PartnerActivityTimeline working={streaming} activity={{
    requestId: activity?.requestId ?? "response",
    stage: activity?.stage ?? (streaming ? "working" : "finished"),
    entries: text ? [...entries, { kind: "narration", id: "partner-response", turn: -1, text, streaming }] : entries,
  }} />;
}
