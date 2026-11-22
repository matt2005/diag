package org.opendiag.app

import android.os.Bundle
import android.os.Handler
import android.os.Looper
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Card
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import uniffi.opencardev_ffi.coreVersion

// Every call into Rust runs on the scan worker thread, never the main thread (OD-A7).
// No adapter is wired: the only scan source is the simulated, hand-written ELM327 text.
class MainActivity : ComponentActivity() {
    private val mainHandler = Handler(Looper.getMainLooper())
    private val worker = ScanWorker { mainHandler.post(it) }

    private var coreVersionText by mutableStateOf("loading")
    private var scanState by mutableStateOf<ScanUiState>(ScanUiState.Idle)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        worker.submit({ coreVersion() }) { result ->
            coreVersionText = result.getOrElse { "unavailable (${it.javaClass.simpleName})" }
        }
        setContent {
            MaterialTheme {
                Surface(modifier = Modifier.fillMaxSize()) {
                    Column(modifier = Modifier.padding(16.dp).verticalScroll(rememberScrollState())) {
                        Text("OpenDIAG", style = MaterialTheme.typography.headlineMedium)
                        Card(modifier = Modifier.padding(top = 16.dp)) {
                            Column(modifier = Modifier.padding(16.dp)) {
                                Text("Core version: $coreVersionText", style = MaterialTheme.typography.titleMedium)
                            }
                        }
                        Text("No adapter connected", style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(top = 16.dp))
                        Text("The native driver is not wired yet.")
                        Text(
                            "Simulated scan: hand-written ELM327 text, no adapter involved.",
                            modifier = Modifier.padding(top = 16.dp),
                        )
                        ScanScreen(
                            state = scanState,
                            onRun = ::runSimulatedScan,
                            runLabel = "Run simulated scan",
                        )
                    }
                }
            }
        }
    }

    private fun runSimulatedScan() {
        scanState = ScanUiState.Running
        worker.submit({ runScan(QueuedBytePipe(RecordedElm327())) }) { result ->
            // A native load failure is not an FfiError, so it is not shown as one.
            scanState = result.fold(
                onSuccess = { ScanUiState.Done(it) },
                onFailure = { ScanUiState.NotRun(it.javaClass.simpleName) },
            )
        }
    }

    override fun onDestroy() {
        worker.shutdown()
        super.onDestroy()
    }
}
