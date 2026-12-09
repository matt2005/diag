// SPDX-License-Identifier: GPL-3.0-only
package org.opendiag.app

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Card
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp

/**
 * The one box every result, status and error message uses, so each section looks the
 * same. [heading] names what the box is about; [content] holds the lines under it.
 */
@Composable
fun ResultBox(heading: String, content: @Composable ColumnScope.() -> Unit) {
    Card {
        Column(modifier = Modifier.padding(16.dp)) {
            Text(heading, style = MaterialTheme.typography.titleMedium)
            content()
        }
    }
}

/** A box holding one line of text, for a status or an error. */
@Composable
fun ResultMessage(heading: String, message: String) {
    ResultBox(heading) { Text(message) }
}

/**
 * The confirmation dialog every send goes through. Pressing the confirm button first calls
 * [onDismiss] (which clears the caller's flag), then [onConfirm]. Nothing is sent until then.
 */
@Composable
fun ConfirmSend(
    title: String,
    text: String,
    confirmLabel: String,
    onConfirm: () -> Unit,
    onDismiss: () -> Unit,
) {
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(title) },
        text = { Text(text) },
        confirmButton = {
            TextButton(onClick = {
                onDismiss()
                onConfirm()
            }) { Text(confirmLabel) }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text(stringResource(R.string.common_cancel)) } },
    )
}

/**
 * A single-line text field. [error] is the text Rust words for a refused value, or null while the value
 * is accepted.
 */
@Composable
fun IdField(label: String, value: String, error: String?, onChange: (String) -> Unit) {
    OutlinedTextField(
        value = value,
        onValueChange = onChange,
        label = { Text(label) },
        singleLine = true,
        isError = error != null,
        supportingText = error?.let { { Text(it) } },
        modifier = Modifier.fillMaxWidth(),
    )
}
