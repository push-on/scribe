import { useEffect, useState, type FormEvent } from "react"
import { ArrowUpIcon, DownloadIcon, KeyRoundIcon, Loader2Icon, PlusIcon, Trash2Icon } from "lucide-react"
import { toast } from "sonner"
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogTrigger,
} from "@/components/ui/alert-dialog"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Card, CardAction, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card"
import { Input } from "@/components/ui/input"
import { Toaster } from "@/components/ui/sonner"
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "@/components/ui/tooltip"

type Key = { id: string; provider: string; label: string; hint: string; added: number }
type Provider = { id: string; name: string; known: boolean; keys: Key[] }
type State = { dir: string; providers: Provider[] }
type Reply = { ok: boolean; message: string; state: State }

// scribe.exe opens this page with a per-session token after the #; every API call carries it (src/web.rs)
const token = location.hash.slice(1)

const USE: Record<string, string> = {
  deepgram: "Used for Bangla (scribe -l bn) and -e deepgram.",
  gemini: "Used for -e gemini.",
}

async function call(cmd: string, body: object = {}): Promise<Reply> {
  let r: Response
  try {
    r = await fetch(`/api/${cmd}`, {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-Token": token },
      body: JSON.stringify(body),
    })
  } catch {
    throw new Error("scribe keys has stopped. Run it again to reopen this window.")
  }
  if (!r.ok) throw new Error("This window has expired. Run scribe keys again.")
  return r.json()
}

export default function App() {
  const [state, setState] = useState<State | null>(null)
  const [error, setError] = useState(token ? "" : "Open this window with scribe keys.")
  const [busy, setBusy] = useState<string | null>(null)

  useEffect(() => {
    if (!token) return
    call("state").then((r) => setState(r.state), (e: Error) => setError(e.message))
    const ping = setInterval(() => call("ping").catch(() => {}), 30_000)
    const bye = () => navigator.sendBeacon("/api/bye", token)
    addEventListener("pagehide", bye)
    return () => {
      clearInterval(ping)
      removeEventListener("pagehide", bye)
    }
  }, [])

  /** Runs one request; true when scribe accepted it. */
  async function run(tag: string, cmd: string, body: object = {}): Promise<boolean> {
    setBusy(tag)
    try {
      const r = await call(cmd, body)
      setState(r.state)
      if (!r.ok) toast.error(r.message)
      else if (r.message) toast.success(r.message)
      return r.ok
    } catch (e) {
      toast.error((e as Error).message)
      return false
    } finally {
      setBusy(null)
    }
  }

  const used = state?.providers.filter((p) => USE[p.id]) ?? []
  const rest = state?.providers.filter((p) => !USE[p.id]) ?? []

  return (
    <TooltipProvider>
      <main className="mx-auto flex max-w-2xl flex-col gap-6 px-5 py-6">
        <header className="flex items-start justify-between gap-4">
          <div className="flex flex-col gap-1">
            <h1 className="flex items-center gap-2 text-xl font-semibold tracking-tight">
              <KeyRoundIcon className="size-5 text-muted-foreground" />
              API keys
            </h1>
            <p className="text-sm text-muted-foreground">
              Keys for a service are tried top to bottom. When one is rejected, out of credit or rate limited, the next takes over.
            </p>
          </div>
          <Button variant="outline" size="sm" disabled={!state || busy !== null} onClick={() => run("import", "import")}>
            {busy === "import" ? <Loader2Icon className="animate-spin" /> : <DownloadIcon />}
            Import from Auto Transcript Pro
          </Button>
        </header>

        {error && <p className="rounded-lg border border-destructive/30 bg-destructive/5 px-4 py-3 text-sm text-destructive">{error}</p>}
        {!state && !error && (
          <p className="flex items-center gap-2 text-sm text-muted-foreground">
            <Loader2Icon className="size-4 animate-spin" /> Loading keys...
          </p>
        )}

        {state && (
          <>
            <section className="flex flex-col gap-3">
              {used.map((p) => (
                <ProviderCard key={p.id} p={p} note={USE[p.id]} busy={busy} run={run} />
              ))}
            </section>
            <section className="flex flex-col gap-3">
              <h2 className="text-sm font-medium text-muted-foreground">Other services</h2>
              {rest.map((p) => (
                <ProviderCard key={p.id} p={p} busy={busy} run={run} compact />
              ))}
              <OtherService busy={busy} run={run} />
            </section>
            <p className="text-xs leading-relaxed text-muted-foreground">
              Encrypted for your Windows account (DPAPI) in <code className="font-mono break-all">{state.dir}</code>. This window only ever sees names and the last 4 characters.
            </p>
          </>
        )}
      </main>
      <Toaster position="bottom-center" />
    </TooltipProvider>
  )
}

type Run = (tag: string, cmd: string, body?: object) => Promise<boolean>

function ProviderCard({ p, note, busy, run, compact }: { p: Provider; note?: string; busy: string | null; run: Run; compact?: boolean }) {
  const [label, setLabel] = useState("")
  const [key, setKey] = useState("")
  const tag = `add:${p.id}`

  async function add(e: FormEvent) {
    e.preventDefault()
    if (!key.trim()) return
    if (await run(tag, "add", { provider: p.id, label, key })) {
      setLabel("")
      setKey("")
    }
  }

  return (
    <Card size={compact ? "sm" : "default"}>
      <CardHeader>
        <CardTitle>{p.name}</CardTitle>
        {note && <CardDescription>{note}</CardDescription>}
        <CardAction>
          <Badge variant={p.keys.length ? "secondary" : "outline"}>
            {p.keys.length} {p.keys.length === 1 ? "key" : "keys"}
          </Badge>
        </CardAction>
      </CardHeader>
      <CardContent className="flex flex-col gap-2">
        {p.keys.map((k, i) => (
          <KeyRow key={k.id} k={k} index={i} busy={busy} run={run} />
        ))}
        {p.known && (
          <form onSubmit={add} className="flex gap-2">
            <Input aria-label={`${p.name} key name`} placeholder="Name (optional)" className="w-36" value={label} onChange={(e) => setLabel(e.target.value)} />
            <Input
              aria-label={`${p.name} API key`}
              type="password"
              placeholder={`Paste ${/^[aeiou]/i.test(p.name) ? "an" : "a"} ${p.name} key`}
              autoComplete="off"
              spellCheck={false}
              className="flex-1 font-mono placeholder:font-sans"
              value={key}
              onChange={(e) => setKey(e.target.value)}
            />
            <Button type="submit" variant={compact ? "outline" : "default"} disabled={busy !== null || !key.trim()}>
              {busy === tag ? <Loader2Icon className="animate-spin" /> : <PlusIcon />}
              {busy === tag ? "Checking" : "Add"}
            </Button>
          </form>
        )}
      </CardContent>
    </Card>
  )
}

function KeyRow({ k, index, busy, run }: { k: Key; index: number; busy: string | null; run: Run }) {
  const testing = busy === `test:${k.id}`
  return (
    <div className="flex items-center gap-3 rounded-lg border bg-muted/30 py-1.5 pr-1.5 pl-3">
      <span className="w-4 text-xs text-muted-foreground tabular-nums">{index + 1}</span>
      <div className="flex min-w-0 flex-1 items-baseline gap-2">
        <span className="truncate font-medium">{k.label}</span>
        <span className="shrink-0 font-mono text-xs text-muted-foreground">····{k.hint}</span>
      </div>
      <Button variant="outline" size="sm" disabled={busy !== null} onClick={() => run(`test:${k.id}`, "test", { id: k.id })}>
        {testing && <Loader2Icon className="animate-spin" />}
        Test
      </Button>
      <Tooltip>
        <TooltipTrigger asChild>
          <Button variant="ghost" size="icon-sm" aria-label="Try this key earlier" disabled={busy !== null || index === 0} onClick={() => run(`up:${k.id}`, "up", { id: k.id })}>
            <ArrowUpIcon />
          </Button>
        </TooltipTrigger>
        <TooltipContent>Try this key earlier</TooltipContent>
      </Tooltip>
      <AlertDialog>
        <AlertDialogTrigger asChild>
          <Button variant="ghost" size="icon-sm" aria-label={`Remove ${k.label}`} className="text-muted-foreground hover:text-destructive" disabled={busy !== null}>
            <Trash2Icon />
          </Button>
        </AlertDialogTrigger>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              Remove {k.label} ····{k.hint}?
            </AlertDialogTitle>
            <AlertDialogDescription>scribe deletes its encrypted copy of this key. You can paste it again later.</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction variant="destructive" onClick={() => run(`remove:${k.id}`, "remove", { id: k.id })}>
              Remove
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  )
}

function OtherService({ busy, run }: { busy: string | null; run: Run }) {
  const [name, setName] = useState("")
  const [key, setKey] = useState("")

  async function add(e: FormEvent) {
    e.preventDefault()
    if (!name.trim() || !key.trim()) return
    if (await run("add:other", "add", { provider: name, label: "", key })) {
      setName("")
      setKey("")
    }
  }

  return (
    <Card size="sm">
      <CardHeader>
        <CardTitle>Another service</CardTitle>
        <CardDescription>Saved without a check.</CardDescription>
      </CardHeader>
      <CardContent>
        <form onSubmit={add} className="flex gap-2">
          <Input aria-label="Service name" placeholder="Service name" className="w-36" value={name} onChange={(e) => setName(e.target.value)} />
          <Input
            aria-label="API key"
            type="password"
            placeholder="Paste the key"
            autoComplete="off"
            spellCheck={false}
            className="flex-1 font-mono placeholder:font-sans"
            value={key}
            onChange={(e) => setKey(e.target.value)}
          />
          <Button type="submit" variant="outline" disabled={busy !== null || !name.trim() || !key.trim()}>
            {busy === "add:other" ? <Loader2Icon className="animate-spin" /> : <PlusIcon />}
            Add
          </Button>
        </form>
      </CardContent>
    </Card>
  )
}
