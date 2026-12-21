// Backups tab (platform-admin): every node's restic snapshots, newest first.
// Snapshots and repo size come from files each node writes after its nightly
// run, so the list is as of that run (after retention pruned it).
import { DatabaseBackup } from 'lucide-react'
import { useBackups, type BackupSnapshot, type NodeBackups } from './api'
import { PageHead } from './views'
import { Empty, QueryState, StatusBadge } from './ui'

const STALE_SECS = 26 * 3600 // mirrors the reconciler's stale-backup alert

function size(b: number | undefined): string {
  if (b === undefined) return '—'
  if (b < 1e6) return `${(b / 1e3).toFixed(0)} kB`
  if (b < 1e9) return `${(b / 1e6).toFixed(1)} MB`
  return `${(b / 1e9).toFixed(2)} GB`
}

function when(iso: string): string {
  const d = new Date(iso)
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })
}

function duration(s: BackupSnapshot['summary']): string {
  if (!s) return '—'
  const secs = (Date.parse(s.backup_end) - Date.parse(s.backup_start)) / 1000
  return Number.isFinite(secs) ? `${secs.toFixed(0)} s` : '—'
}

function NodeCard({ n }: { n: NodeBackups }) {
  const snaps = [...n.snapshots].sort((a, b) => Date.parse(b.time) - Date.parse(a.time))
  const last = snaps[0] ? Date.parse(snaps[0].time) : 0
  const stale = !last || Date.now() / 1000 - last / 1000 > STALE_SECS
  return (
    <div className="rounded-lg border bg-card px-4 py-3">
      <div className="flex flex-wrap items-center gap-3">
        <div className="flex-1 font-semibold">{n.node}</div>
        <span className="text-xs text-muted-foreground">
          {snaps.length} snapshot{snaps.length === 1 ? '' : 's'} · {size(n.stats?.total_size)} in repo
        </span>
        {!n.reachable ? <StatusBadge tone="danger" dot title={n.error ?? ''}>unreachable</StatusBadge>
          : !last ? <StatusBadge tone="danger" dot>never backed up</StatusBadge>
          : stale ? <StatusBadge tone="warn" dot>stale</StatusBadge>
          : <StatusBadge tone="success" dot>ok</StatusBadge>}
      </div>
      {snaps.length > 0 && (
        <div className="mt-3 overflow-x-auto">
          <table className="w-full text-xs">
            <thead>
              <tr className="text-left text-muted-foreground">
                <th className="py-1 pr-3 font-medium">time</th>
                <th className="py-1 pr-3 font-medium">snapshot</th>
                <th className="py-1 pr-3 font-medium">kept as</th>
                <th className="py-1 pr-3 font-medium">added</th>
                <th className="py-1 pr-3 font-medium">read</th>
                <th className="py-1 pr-3 font-medium">files</th>
                <th className="py-1 font-medium">took</th>
              </tr>
            </thead>
            <tbody className="font-mono">
              {snaps.map((s) => (
                <tr key={s.id} className="border-t" title={s.paths.join('\n')}>
                  <td className="py-1 pr-3">{when(s.time)}</td>
                  <td className="py-1 pr-3">{s.short_id}</td>
                  <td className="py-1 pr-3 font-sans">
                    <span className="flex flex-wrap gap-1">
                      {(s.keep ?? []).map((k) => (
                        <StatusBadge key={k} tone={k === 'latest' ? 'accent' : 'muted'}>{k}</StatusBadge>
                      ))}
                    </span>
                  </td>
                  <td className="py-1 pr-3">{size(s.summary?.data_added_packed ?? s.summary?.data_added)}</td>
                  <td className="py-1 pr-3">{size(s.summary?.total_bytes_processed)}</td>
                  <td className="py-1 pr-3">{s.summary?.total_files_processed ?? '—'}</td>
                  <td className="py-1">{duration(s.summary)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  )
}

export function Backups() {
  const q = useBackups()
  return (
    <div>
      <PageHead title="Backups" sub="restic → Cloudflare R2 · nightly 03:30" />
      <QueryState isLoading={q.isLoading} error={q.error}>
        {q.data?.length
          ? <div className="space-y-4">{q.data.map((n) => <NodeCard key={n.node} n={n} />)}</div>
          : <Empty><DatabaseBackup className="mx-auto mb-2 size-5" />No nodes</Empty>}
      </QueryState>
    </div>
  )
}
