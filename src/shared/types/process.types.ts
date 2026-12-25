export interface ProcessEntry {
  pid: number
  /** Seconds since the epoch. With `pid` it names one process for good. */
  startTime: number
  name: string
  /** Credentials are masked. */
  command: string
  /** Percent of one core, so it can exceed 100. */
  cpu: number
  /** Bytes. */
  memory: number
  /** Started by this app: its terminals, agents and plugins. */
  fromApp: boolean
  canEnd: boolean
}

export interface ProcessSnapshot {
  processes: ProcessEntry[]
  /** Percent of the whole machine. */
  cpu: number
  memoryUsed: number
  memoryTotal: number
}

export interface EndProcessRequest {
  pid: number
  startTime: number
  force: boolean
}

export interface EndProcessResult {
  /** False when the process was asked to quit but is still running. */
  ended: boolean
}
