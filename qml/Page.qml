import QtQuick
import Quickshell
import Quickshell.Widgets
import qs.island

// The control center page: skwd's library as pictures, with a search box
// and a filter above. A click applies the wallpaper to the screen picked
// next to the search box, or to every screen, a right click marks it as a
// favourite. The one showing there has an outline.
Item {
    id: root

    property var payload: null
    readonly property var library: payload?.library ?? []
    readonly property var recent: payload?.recent ?? []
    readonly property var counts: payload?.counts ?? ({})
    readonly property bool available: payload?.available ?? false
    // Every key a screen shows.
    readonly property var showing: (payload?.outputs ?? []).filter(output => onScreen === "" || output.name === onScreen).map(output => output.key)
    // skwd's screens from left to right, with where Quickshell puts them.
    readonly property var screens: {
        const x = name => Quickshell.screens.find(screen => screen.name === name)?.x ?? 0;
        return (payload?.outputs ?? []).slice().sort((a, b) => x(a.name) - x(b.name) || a.name.localeCompare(b.name));
    }
    // The screen a click applies to, by name, or "" for every screen.
    property string target: ""
    // `target` while that screen is plugged in, else every screen.
    readonly property string onScreen: screens.some(output => output.name === target) ? target : ""
    property string filter: recent.length > 0 ? "recent" : "all"

    readonly property var shown: {
        const query = search.text.trim().toLowerCase().split(/\s+/).filter(word => word !== "");
        let items = root.library;
        if (root.filter === "recent") {
            const byKey = {};
            for (const item of items)
                byKey[item.key] = item;
            items = root.recent.map(key => byKey[key]).filter(item => item);
        } else if (root.filter === "favourites") {
            items = items.filter(item => item.favourite);
        } else if (root.filter !== "all") {
            items = items.filter(item => item.type === root.filter);
        }
        if (query.length > 0)
            items = items.filter(item => {
                const haystack = `${item.name} ${item.key} ${item.label}`.toLowerCase();
                return query.every(word => haystack.includes(word));
            });
        return items;
    }

    readonly property int columns: 3
    readonly property real cellWidth: Math.floor(width / columns)
    readonly property real cellHeight: Math.round((cellWidth - Theme.spaceSmall) * 9 / 16) + Theme.spaceSmall
    // The control center's `tallest`: the most height it gives a page
    // before it clips it. Found up the parents, 480 px when it isn't there.
    readonly property real room: {
        for (let item = parent; item; item = item.parent)
            if (item.tallest !== undefined)
                return item.tallest;
        return 480;
    }
    readonly property real chrome: toolbar.height + filters.height + Theme.spaceMedium * 2
    // The grid takes what's left of `room`, at least one row, and scrolls
    // the rest, so the last row can come fully into view.
    readonly property real gridHeight: Math.max(cellHeight, Math.min(Math.ceil(shown.length / columns) * cellHeight, room - chrome))

    implicitHeight: chrome + (shown.length === 0 ? 80 : gridHeight)

    Item {
        id: toolbar

        width: parent.width
        height: 32

        Rectangle {
            anchors.left: parent.left
            anchors.right: screenPicker.visible ? screenPicker.left : buttons.left
            anchors.rightMargin: Theme.spaceMedium
            height: parent.height
            radius: height / 2
            color: Theme.surface

            Symbol {
                id: magnifier

                x: 12
                anchors.verticalCenter: parent.verticalCenter
                name: "search"
                size: 14
                color: Theme.muted
            }

            TextInput {
                id: search

                anchors.left: magnifier.right
                anchors.leftMargin: Theme.spaceSmall
                anchors.right: parent.right
                anchors.rightMargin: Theme.spaceMedium
                anchors.verticalCenter: parent.verticalCenter
                color: Theme.foreground
                selectionColor: Theme.accent
                font.pixelSize: Theme.textBody
                font.family: Theme.fontFamily
                clip: true

                Text {
                    visible: search.text === ""
                    text: root.available ? `${root.counts.all ?? 0} wallpapers` : (root.payload?.problem ?? "Skwd isn't running")
                    color: Theme.muted
                    font: search.font
                }
            }
        }

        // Which screen a click or Random applies to, shown with two
        // screens or more. The names come from where the screens sit:
        // Left and Right with two, Left, Middle and Right with three,
        // numbers past that.
        Segmented {
            id: screenPicker

            anchors.right: buttons.left
            anchors.rightMargin: Theme.spaceMedium
            anchors.verticalCenter: parent.verticalCenter
            visible: root.screens.length > 1
            width: 92 * options.length
            height: parent.height
            options: {
                const count = root.screens.length;
                const names = count === 2 ? ["Left", "Right"] : count === 3 ? ["Left", "Middle", "Right"] : [];
                return [
                    {
                        "value": "",
                        "label": "All screens"
                    }
                ].concat(root.screens.map((output, index) => ({
                            "value": output.name,
                            "label": names[index] ?? `Screen ${index + 1}`
                        })));
            }
            current: root.onScreen
            onPicked: value => root.target = value
        }

        Row {
            id: buttons

            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            spacing: Theme.spaceSmall

            Button {
                icon: "shuffle"
                text: "Random"
                onClicked: {
                    const kinds = ["we", "video", "static"];
                    const kind = kinds.includes(root.filter) ? root.filter : "any";
                    const favourites = root.filter === "favourites";
                    const args = [favourites ? "any" : kind, favourites ? "true" : "false"];
                    Daemon.command("skwd", "random", root.onScreen === "" ? args : args.concat([root.onScreen]));
                }
            }

            Button {
                icon: "photo_library"
                text: "Picker"
                onClicked: {
                    Daemon.command("control-center", "close", []);
                    Daemon.command("skwd", "picker", []);
                }
            }
        }
    }

    Segmented {
        id: filters

        anchors.top: toolbar.bottom
        anchors.topMargin: Theme.spaceMedium
        width: parent.width
        height: 30
        options: {
            const options = [];
            if (root.recent.length > 0)
                options.push({
                    "value": "recent",
                    "label": "Recent"
                });
            if ((root.counts.favourites ?? 0) > 0)
                options.push({
                    "value": "favourites",
                    "label": "Favourites"
                });
            options.push({
                "value": "all",
                "label": "All"
            });
            for (const [value, label] of [["we", "Scenes"], ["video", "Videos"], ["static", "Images"]])
                if ((root.counts[value] ?? 0) > 0)
                    options.push({
                        "value": value,
                        "label": label
                    });
            return options;
        }
        current: root.filter
        onPicked: value => root.filter = value
    }

    Text {
        anchors.top: filters.bottom
        anchors.topMargin: Theme.spaceMedium
        anchors.horizontalCenter: parent.horizontalCenter
        height: 80
        verticalAlignment: Text.AlignVCenter
        visible: root.shown.length === 0
        text: search.text === "" ? "Nothing here yet" : "No matches"
        color: Theme.muted
        font.pixelSize: Theme.textBody
        font.family: Theme.fontFamily
    }

    GridView {
        id: grid

        anchors.top: filters.bottom
        anchors.topMargin: Theme.spaceMedium
        width: root.cellWidth * root.columns
        height: root.gridHeight
        cellWidth: root.cellWidth
        cellHeight: root.cellHeight
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        model: root.shown
        cacheBuffer: root.cellHeight * 2

        ScrollFade {
            view: grid
        }

        WheelScroll {
            view: grid
        }

        delegate: Item {
            id: cell

            required property var modelData
            readonly property bool current: root.showing.includes(modelData.key)

            width: root.cellWidth
            height: root.cellHeight

            Item {
                id: tile

                anchors.fill: parent
                anchors.rightMargin: Theme.spaceSmall
                anchors.bottomMargin: Theme.spaceSmall

                Rectangle {
                    anchors.fill: parent
                    radius: Theme.radiusSmall
                    color: Theme.raised
                }

                ClippingRectangle {
                    anchors.fill: parent
                    radius: Theme.radiusSmall
                    color: "transparent"

                    Image {
                        // A Mature or Questionable one stays a few big
                        // pixels until hovered, with `mature = "blur"`.
                        readonly property bool veiled: (root.payload?.blur ?? false) && cell.modelData.mature && !area.containsMouse

                        anchors.fill: parent
                        source: cell.modelData.thumb ? `file://${cell.modelData.thumb}` : ""
                        sourceSize.width: veiled ? 16 : tile.width * 1.5
                        sourceSize.height: veiled ? 9 : tile.height * 1.5
                        smooth: !veiled
                        fillMode: Image.PreserveAspectCrop
                        asynchronous: true
                        opacity: status === Image.Ready ? 1 : 0

                        Behavior on opacity {
                            NumberAnimation {
                                duration: Theme.fast
                            }
                        }
                    }

                    // The name, on a shade at the bottom while hovered.
                    Rectangle {
                        anchors.left: parent.left
                        anchors.right: parent.right
                        anchors.bottom: parent.bottom
                        height: name.implicitHeight + 8
                        color: "#b3000000"
                        opacity: area.containsMouse ? 1 : 0

                        Behavior on opacity {
                            NumberAnimation {
                                duration: Theme.fast
                            }
                        }

                        Text {
                            id: name

                            anchors.left: parent.left
                            anchors.right: parent.right
                            anchors.verticalCenter: parent.verticalCenter
                            anchors.leftMargin: 6
                            anchors.rightMargin: 6
                            text: cell.modelData.name
                            elide: Text.ElideRight
                            color: "#ffffff"
                            font.pixelSize: Theme.textCaption
                            font.family: Theme.fontFamily
                        }
                    }
                }

                Symbol {
                    visible: cell.modelData.favourite
                    anchors.top: parent.top
                    anchors.right: parent.right
                    anchors.margins: 5
                    name: "favorite"
                    filled: true
                    size: 14
                    color: Theme.accent
                }

                Rectangle {
                    anchors.fill: parent
                    radius: Theme.radiusSmall
                    color: "transparent"
                    border.width: cell.current ? 2 : area.containsMouse ? 1 : 0
                    border.color: cell.current ? Theme.accent : Theme.highlight
                }

                MouseArea {
                    id: area

                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    acceptedButtons: Qt.LeftButton | Qt.RightButton
                    onClicked: mouse => {
                        if (mouse.button === Qt.RightButton)
                            Daemon.command("skwd", "favourite", [cell.modelData.key]);
                        else
                            Daemon.command("skwd", "apply", root.onScreen === "" ? [cell.modelData.key] : [cell.modelData.key, root.onScreen]);
                    }
                }
            }
        }
    }
}
