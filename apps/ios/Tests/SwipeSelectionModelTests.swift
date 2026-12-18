import XCTest
@testable import PhotoEditor

final class SwipeSelectionModelTests: XCTestCase {
    func testSwipeSelectsRangeAndRestoresOriginalStatesWhenShrinking() {
        var selection: Set<Int> = [4]
        let isSelected: (Int) -> Bool = { selection.contains($0) }
        func apply(_ changes: [(index: Int, selected: Bool)]) {
            for change in changes {
                if change.selected { selection.insert(change.index) } else { selection.remove(change.index) }
            }
        }

        var model = SwipeSelectionModel(anchor: 2, isSelected: isSelected)
        XCTAssertTrue(model.targetState)
        apply(model.initialChanges)
        XCTAssertEqual(selection, [2, 4])

        apply(model.update(to: 5, isSelected: isSelected))
        XCTAssertEqual(selection, [2, 3, 4, 5])

        // Shrinking back reverts items that left the range to their pre-swipe state.
        apply(model.update(to: 3, isSelected: isSelected))
        XCTAssertEqual(selection, [2, 3, 4])

        // Crossing over the anchor sweeps the other direction.
        apply(model.update(to: 0, isSelected: isSelected))
        XCTAssertEqual(selection, [0, 1, 2, 4])
        XCTAssertEqual(model.range, 0...2)
        XCTAssertTrue(model.update(to: 0, isSelected: isSelected).isEmpty)
    }

    func testSwipeStartingOnSelectedItemDeselects() {
        var selection: Set<Int> = [0, 1, 2, 3]
        let isSelected: (Int) -> Bool = { selection.contains($0) }
        var model = SwipeSelectionModel(anchor: 1, isSelected: isSelected)
        XCTAssertFalse(model.targetState)
        for change in model.initialChanges + model.update(to: 3, isSelected: isSelected) {
            if change.selected { selection.insert(change.index) } else { selection.remove(change.index) }
        }
        XCTAssertEqual(selection, [0])
    }
}
