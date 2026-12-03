// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors

/**
 * The one thread that calls into Rust (OD-A7). Jobs run in order; the result goes to
 * [deliver], which the caller points at the main thread. The UI thread never calls
 * UniFFI, because a scan blocks for as long as the adapter takes to answer.
 */
class ScanWorker(private val deliver: (() -> Unit) -> Unit) {
    private val executor: ExecutorService = Executors.newSingleThreadExecutor { task ->
        Thread(task, "opendiag-scan-worker").apply { isDaemon = true }
    }

    fun <T> submit(job: () -> T, onDone: (Result<T>) -> Unit) {
        executor.execute {
            val result = runCatching(job)
            deliver { onDone(result) }
        }
    }

    fun shutdown() {
        executor.shutdownNow()
    }
}
