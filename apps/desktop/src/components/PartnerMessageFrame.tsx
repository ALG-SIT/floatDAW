import type { ReactNode } from "react";

/** Common outer message frame used by built-in and ACP conversation renderers. */
export function PartnerMessageFrame({ className, role, as = "div", messageId, children }: { className: string; role: "user" | "model"; as?: "div" | "article"; messageId?: string; children: ReactNode }) {
  const Component = as;
  return <Component className={className} data-partner-role={role} data-chat-message-id={messageId}>{children}</Component>;
}
