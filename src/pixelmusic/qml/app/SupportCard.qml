import QtQuick
import QtQuick.Layouts
import QtQuick.Templates as T
import Md3
import PixelMusic.Core

// Settings → About: Support section matching the Android app's AboutScreen.kt.
// Provides Donate (UPI India QR/copy dialog + Ko-fi global link), Telegram, and upstream GitHub link.
SettingsCard {
    id: root
    title: I18n.t("Support")
    icon: "favorite"
    grouped: true

    readonly property string upiId: "anshulyadavv@fam"
    readonly property string upiName: "PixelMusic Development"
    readonly property string upiNote: "Support PixelMusic"
    readonly property string kofiUrl: "https://ko-fi.com/ianshulyadav"
    readonly property string telegramUrl: "https://t.me/PixelMusicApp"
    readonly property string upstreamRepoUrl: "https://github.com/ianshulyadav/ThePixelMusic"

    function say(text) {
        const w = root.Window.window
        if (w && typeof w.notify === "function")
            w.notify(text, "", null)
    }

    function openDonate() {
        donatePopup.showUpi = false
        donatePopup.open()
    }

    SettingsCategoryRow {
        first: true
        title: I18n.t("Donate for support")
        subtitle: I18n.t("Help keep PixelMusic free and independent (UPI / Ko-fi)")
        icon: "favorite"
        tone: "tertiary"
        trailingIcon: "chevron_right"
        onClicked: root.openDonate()
    }
    SettingsCategoryRow {
        title: I18n.t("Telegram")
        subtitle: "t.me/PixelMusicApp"
        icon: "message"
        tone: "secondary"
        trailingIcon: "open_in_new"
        onClicked: Qt.openUrlExternally(root.telegramUrl)
    }
    SettingsCategoryRow {
        last: true
        title: I18n.t("GitHub (Android app)")
        subtitle: root.upstreamRepoUrl.replace("https://", "")
        icon: "code"
        tone: "primary"
        trailingIcon: "open_in_new"
        onClicked: Qt.openUrlExternally(root.upstreamRepoUrl)
    }

    // ── Support Development / UPI dialog (mirrors Android DonateDialog + UpiPaymentDialog) ──
    T.Popup {
        id: donatePopup
        parent: T.Overlay.overlay
        x: 0
        y: 0
        width: parent ? parent.width : 0
        height: parent ? parent.height : 0
        padding: 0
        modal: true
        dim: false
        focus: true
        closePolicy: T.Popup.CloseOnEscape
        background: null
        property bool showUpi: false

        readonly property string upiUri: "upi://pay?pa=" + encodeURIComponent(root.upiId)
            + "&pn=" + encodeURIComponent(root.upiName)
            + "&cu=INR&tn=" + encodeURIComponent(root.upiNote)
        readonly property string qrUrl: "https://api.qrserver.com/v1/create-qr-code/?size=280x280&margin=6&data="
            + encodeURIComponent(upiUri)

        enter: Transition { NumberAnimation { property: "opacity"; from: 0; to: 1; duration: Theme.motion.effectsFast } }
        exit: Transition { NumberAnimation { property: "opacity"; to: 0; duration: Theme.motion.effectsFast } }

        contentItem: Item {
            Rectangle {
                anchors.fill: parent
                color: Theme.scrim
                opacity: 0.36
                MouseArea {
                    anchors.fill: parent
                    acceptedButtons: Qt.AllButtons
                    onClicked: donatePopup.close()
                    onWheel: wheel => wheel.accepted = true
                }
            }

            Rectangle {
                id: card
                anchors.centerIn: parent
                width: Math.min(440, parent.width - 48)
                implicitHeight: cardCol.implicitHeight + 48
                radius: Theme.shape.extraLarge
                color: Theme.surfaceContainerHigh
                Elevation { target: card; level: 3 }
                MouseArea { anchors.fill: parent; acceptedButtons: Qt.AllButtons; onWheel: wheel => wheel.accepted = true }

                ColumnLayout {
                    id: cardCol
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: parent.top
                    anchors.margins: 24
                    spacing: 14

                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 10
                        Icon {
                            name: donatePopup.showUpi ? "account_circle" : "favorite"
                            size: 24
                            fill: 1
                            color: donatePopup.showUpi ? Theme.primary : Theme.tertiary
                        }
                        Label {
                            Layout.fillWidth: true
                            text: donatePopup.showUpi ? I18n.t("UPI Payment") : I18n.t("Support Development")
                            type: "titleLarge"
                            weight: 700
                        }
                        IconButton { icon: "close"; onClicked: donatePopup.close() }
                    }

                    // ── Option chooser (UPI / Ko-fi) ──
                    ColumnLayout {
                        Layout.fillWidth: true
                        visible: !donatePopup.showUpi
                        spacing: 10

                        Label {
                            Layout.fillWidth: true
                            text: I18n.t("Choose how you'd like to support PixelMusic:")
                            type: "bodyMedium"
                            color: Theme.fgSurfaceVariant
                            wrapMode: Text.WordWrap
                        }

                        // Option 1: UPI (India)
                        Rectangle {
                            Layout.fillWidth: true
                            implicitHeight: upiRow.implicitHeight + 24
                            radius: Theme.shape.large
                            color: upiArea.containsMouse
                                ? Qt.tint(Theme.primaryContainer, Qt.alpha(Theme.fgPrimaryContainer, Theme.stateLayer.hover))
                                : Theme.primaryContainer
                            Behavior on color { enabled: !Theme.transitioning; ColorAnimation { duration: Theme.motion.effectsFast } }
                            RowLayout {
                                id: upiRow
                                anchors.fill: parent
                                anchors.margins: 14
                                spacing: 12
                                Rectangle {
                                    Layout.preferredWidth: 40
                                    Layout.preferredHeight: 40
                                    radius: 20
                                    color: Qt.alpha(Theme.primary, 0.2)
                                    Icon { anchors.centerIn: parent; name: "favorite"; size: 20; fill: 1; color: Theme.fgPrimaryContainer }
                                }
                                ColumnLayout {
                                    Layout.fillWidth: true
                                    spacing: 1
                                    Label { text: I18n.t("UPI (India)"); type: "titleMedium"; weight: 700; color: Theme.fgPrimaryContainer }
                                    Label {
                                        Layout.fillWidth: true
                                        text: I18n.t("Scan QR code or copy UPI ID (India only)")
                                        type: "bodySmall"
                                        color: Qt.alpha(Theme.fgPrimaryContainer, 0.78)
                                        wrapMode: Text.WordWrap
                                    }
                                }
                                Icon { name: "chevron_right"; size: 20; color: Qt.alpha(Theme.fgPrimaryContainer, 0.8) }
                            }
                            MouseArea {
                                id: upiArea
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: donatePopup.showUpi = true
                            }
                        }

                        // Option 2: Ko-fi (Global)
                        Rectangle {
                            Layout.fillWidth: true
                            implicitHeight: kofiRow.implicitHeight + 24
                            radius: Theme.shape.large
                            color: kofiArea.containsMouse
                                ? Qt.tint(Theme.tertiaryContainer, Qt.alpha(Theme.fgTertiaryContainer, Theme.stateLayer.hover))
                                : Theme.tertiaryContainer
                            Behavior on color { enabled: !Theme.transitioning; ColorAnimation { duration: Theme.motion.effectsFast } }
                            RowLayout {
                                id: kofiRow
                                anchors.fill: parent
                                anchors.margins: 14
                                spacing: 12
                                Rectangle {
                                    Layout.preferredWidth: 40
                                    Layout.preferredHeight: 40
                                    radius: 20
                                    color: Qt.alpha(Theme.tertiary, 0.2)
                                    Icon { anchors.centerIn: parent; name: "public"; size: 20; fill: 1; color: Theme.fgTertiaryContainer }
                                }
                                ColumnLayout {
                                    Layout.fillWidth: true
                                    spacing: 1
                                    Label { text: "Ko-fi"; type: "titleMedium"; weight: 700; color: Theme.fgTertiaryContainer }
                                    Label {
                                        Layout.fillWidth: true
                                        text: I18n.t("Card / PayPal (Global)")
                                        type: "bodySmall"
                                        color: Qt.alpha(Theme.fgTertiaryContainer, 0.78)
                                        wrapMode: Text.WordWrap
                                    }
                                }
                                Icon { name: "open_in_new"; size: 18; color: Qt.alpha(Theme.fgTertiaryContainer, 0.8) }
                            }
                            MouseArea {
                                id: kofiArea
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: {
                                    donatePopup.close()
                                    Qt.openUrlExternally(root.kofiUrl)
                                }
                            }
                        }
                    }

                    // ── UPI QR + 1-tap copy view ──
                    ColumnLayout {
                        Layout.fillWidth: true
                        visible: donatePopup.showUpi
                        spacing: 12

                        Label {
                            Layout.fillWidth: true
                            horizontalAlignment: Text.AlignHCenter
                            text: I18n.t("Scan the QR code with any UPI app or copy the UPI ID below.")
                            type: "bodySmall"
                            color: Theme.fgSurfaceVariant
                            wrapMode: Text.WordWrap
                        }

                        Rectangle {
                            Layout.alignment: Qt.AlignHCenter
                            Layout.preferredWidth: 210
                            Layout.preferredHeight: 210
                            radius: Theme.shape.large
                            color: "#ffffff"
                            clip: true
                            Image {
                                anchors.fill: parent
                                anchors.margins: 10
                                asynchronous: true
                                fillMode: Image.PreserveAspectFit
                                source: donatePopup.visible && donatePopup.showUpi ? donatePopup.qrUrl : ""
                            }
                        }

                        // 1-tap Copy UPI ID pill
                        Rectangle {
                            Layout.alignment: Qt.AlignHCenter
                            implicitWidth: copyRow.implicitWidth + 32
                            implicitHeight: 40
                            radius: 20
                            color: copyArea.containsMouse
                                ? Qt.tint(Theme.surfaceContainerHighest, Qt.alpha(Theme.fgSurface, Theme.stateLayer.hover))
                                : Theme.surfaceContainerHighest
                            border.width: 1
                            border.color: Qt.alpha(Theme.outlineVariant, 0.6)
                            RowLayout {
                                id: copyRow
                                anchors.centerIn: parent
                                spacing: 8
                                Icon { name: "content_copy"; size: 18; color: Theme.primary }
                                Label { text: root.upiId; type: "labelLarge"; weight: 600; color: Theme.fgSurface }
                            }
                            MouseArea {
                                id: copyArea
                                anchors.fill: parent
                                hoverEnabled: true
                                cursorShape: Qt.PointingHandCursor
                                onClicked: {
                                    Auth.copyToClipboard(root.upiId)
                                    root.say(I18n.t("UPI ID copied: {0}", root.upiId))
                                }
                            }
                        }

                        RowLayout {
                            Layout.fillWidth: true
                            spacing: 8
                            Button {
                                text: I18n.t("Back")
                                style: "text"
                                onClicked: donatePopup.showUpi = false
                            }
                            Item { Layout.fillWidth: true }
                            Button {
                                text: I18n.t("Done")
                                style: "filled"
                                onClicked: donatePopup.close()
                            }
                        }
                    }
                }
            }
        }
    }
}
