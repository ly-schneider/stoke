import { useState } from "react";
import { logoUrl } from "../lib/api/logos";
import { initials } from "../lib/format";
import { cn } from "./ui";

/** Sender logo tile, or a round monogram when there is no logo. */
export function SenderAvatar({
  name,
  email,
  logoDomain,
  size = 36,
  className,
}: {
  name: string | null;
  email: string;
  logoDomain: string | null;
  size?: number;
  className?: string;
}) {
  const url = logoUrl(logoDomain);
  const [failed, setFailed] = useState<string | null>(null);
  if (url && failed !== url) {
    return (
      <img
        src={url}
        alt=""
        draggable={false}
        onError={() => setFailed(url)}
        className={cn("shrink-0 object-cover", className)}
        style={{ width: size, height: size, borderRadius: size >= 40 ? 11 : 10 }}
      />
    );
  }
  return (
    <span
      aria-hidden
      className={cn("flex shrink-0 items-center justify-center rounded-full bg-hover text-ink-secondary", className)}
      style={{ width: size, height: size, fontSize: size >= 64 ? 20 : size >= 36 ? 13 : 10, fontWeight: 500 }}
    >
      {initials(name || email)}
    </span>
  );
}

/** Square monogram for accounts ("A" for Atelier Nord). */
export function AccountTile({ name, size = 20, className }: { name: string; size?: number; className?: string }) {
  return (
    <span
      aria-hidden
      className={cn("flex shrink-0 items-center justify-center bg-hover font-semibold text-ink-secondary", className)}
      style={{ width: size, height: size, borderRadius: size > 24 ? 10 : 6, fontSize: size > 24 ? 13 : 11 }}
    >
      {name.trim().charAt(0).toUpperCase()}
    </span>
  );
}
