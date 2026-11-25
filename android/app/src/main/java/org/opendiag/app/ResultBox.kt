package org.opendiag.app

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Card
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp

/**
 * The one box every result, status and error message uses, so each section looks the
 * same. [heading] names what the box is about; [content] holds the lines under it.
 */
@Composable
fun ResultBox(heading: String, content: @Composable ColumnScope.() -> Unit) {
    Card(modifier = Modifier.padding(top = 8.dp)) {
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
