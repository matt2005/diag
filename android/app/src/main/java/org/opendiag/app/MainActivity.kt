package org.opendiag.app

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Card
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp

// The Rust core is not linked yet (Phase 11: UniFFI and cargo-ndk come later).
// This screen shows static text only and makes no claim about any adapter.
class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContent {
            MaterialTheme {
                Surface(modifier = Modifier.fillMaxSize()) {
                    Column(modifier = Modifier.padding(16.dp)) {
                        Text("OpenDIAG", style = MaterialTheme.typography.headlineMedium)
                        Card(modifier = Modifier.padding(top = 16.dp)) {
                            Column(modifier = Modifier.padding(16.dp)) {
                                Text("No adapter connected", style = MaterialTheme.typography.titleMedium)
                                Text("The native driver is not wired yet.")
                            }
                        }
                    }
                }
            }
        }
    }
}
