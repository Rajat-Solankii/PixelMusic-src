import QtQuick
import QtQuick.Layouts
import Md3
import PixelMusic.Core

// A playlist import running in the background (ImportPlaylistDialog can be closed while it runs): the wavy line
// fills as songs are matched, the song count under it on the left, the percentage on the right. Clicking it opens
// the import window again. Shown only while an import runs.
Rectangle {
    id: root

    signal clicked()

    readonly property int done: Library.importDone
    readonly property int total: Library.importTotal
    // 0 songs known yet: the source is still being read
    readonly property real fraction: total > 0 ? Math.min(1, done / total) : 0

    visible: Library.importRunning
    implicitHeight: content.implicitHeight + 24
    radius: Theme.shape.large
    color: area.containsMouse ? Theme.surfaceContainerHighest : Theme.surfaceContainerHigh
    Behavior on color { ColorAnimation { duration: Theme.motion.effectsFast } }

    ColumnLayout {
        id: content
        x: 12
        y: 12
        width: parent.width - 24
        spacing: 8

        RowLayout {
            Layout.fillWidth: true
            spacing: 8
            Icon { name: "download"; size: 18; color: Theme.primary }
            Label {
                Layout.fillWidth: true
                text: I18n.t("Importing playlist")
                type: "labelLarge"
                elide: Text.ElideRight
            }
        }

        WavyProgress {
            Layout.fillWidth: true
            value: root.fraction
        }

        RowLayout {
            Layout.fillWidth: true
            spacing: 8
            Label {
                Layout.fillWidth: true
                text: root.total > 0 ? I18n.t("{0} of {1} songs", root.done, root.total) : I18n.t("Reading the playlist…")
                type: "labelSmall"
                color: Theme.fgSurfaceVariant
                elide: Text.ElideRight
            }
            Label {
                visible: root.total > 0
                text: Math.round(root.fraction * 100) + "%"
                type: "labelSmall"
                color: Theme.primary
            }
        }
    }

    MouseArea {
        id: area
        anchors.fill: parent
        hoverEnabled: true
        cursorShape: Qt.PointingHandCursor
        onClicked: root.clicked()
    }
}
