@testable import Camlock
import Testing

private func exact(_ lexeme: String) throws -> ExactDecimal {
    try #require(ExactDecimal(lexeme))
}

struct ExactDecimalTests {
    @Test func multipleOfIsExact() throws {
        #expect(try exact("0.3").isMultiple(of: exact("0.01")))
        #expect(try exact("0.3").isMultiple(of: exact("0.1")))
        #expect(try !exact("0.3").isMultiple(of: exact("0.2")))
        #expect(try exact("-7.5").isMultiple(of: exact("2.5")))
        #expect(try exact("0").isMultiple(of: exact("3.7")))
        #expect(try !exact("1").isMultiple(of: exact("0")))
        #expect(try !exact("0.05").isMultiple(of: exact("0.1")))
        #expect(try exact("1200").isMultiple(of: exact("4e2")))
    }

    @Test func multipleOfUsesModularExponentiationForLargeExponents() throws {
        let huge = String(repeating: "0", count: 4000)
        let tenPower = try #require(ExactDecimal(JSONNumber(
            lexeme: "1" + huge, doubleValue: .infinity, isIntegerLexeme: true,
        )))
        let sevenTenPower = try #require(ExactDecimal(JSONNumber(
            lexeme: "7" + huge, doubleValue: .infinity, isIntegerLexeme: true,
        )))
        #expect(try !tenPower.isMultiple(of: exact("7e-300")))
        #expect(try sevenTenPower.isMultiple(of: exact("7e-300")))
        #expect(try tenPower.isMultiple(of: exact("1024")))
        #expect(try !tenPower.isMultiple(of: exact("3")))
        #expect(try exact("3e-300").isMultiple(of: exact("1e-300")))
        #expect(try !exact("1e-300").isMultiple(of: exact("3e-300")))
        let prime = "170141183460469231731687303715884105727"
        #expect(try exact(prime + "e100").isMultiple(of: exact(prime + "e-200")))
        #expect(try !exact("2e100").isMultiple(of: exact(prime)))
        let divisor = "1" + String(repeating: "7", count: 200)
        #expect(try exact(divisor + "e50").isMultiple(of: exact(divisor + "e-100")))
        #expect(try !exact("1e300").isMultiple(of: exact(divisor)))
        #expect(try !tenPower.isMultiple(of: exact(divisor + "e-90")))
    }

    @Test func rejectsUnderflowAndOutOfRangeValues() throws {
        #expect(ExactDecimal("1e-400") == nil)
        #expect(ExactDecimal("1e309") == nil)
        #expect(ExactDecimal("-1e309") == nil)
        #expect(ExactDecimal("1e99999999999999999999999") == nil)
        #expect(ExactDecimal("1e-99999999999999999999999") == nil)
        #expect(try exact("0e-4096").isZero)
        #expect(ExactDecimal("0e-4097") == nil)
        #expect(try exact("1e-300").doubleValue == 1e-300)
        #expect(try exact("-0.0").isZero)
    }

    @Test func enforcesLexemeLengthAndExponentBounds() throws {
        let longest = "0." + String(repeating: "1", count: 4094)
        #expect(try exact(longest).exponent == -4094)
        #expect(ExactDecimal(longest + "1") == nil)
        #expect(try exact("1e300").exponent == 300)
        #expect(try exact("1." + String(repeating: "0", count: 300) + "e-4").exponent == -304)
        #expect(try exact("0e4096").isZero)
        #expect(ExactDecimal("0e4097") == nil)
        #expect(ExactDecimal("1e4096") == nil)
    }

    @Test(arguments: [
        ("1E30", 30),
        ("1e31", 31),
        ("1e-31", -31),
        ("12.5e-1", 0),
        ("0.00", -2),
        ("007", 0),
        ("0.0100", -2),
    ])
    func adjustedExponent(lexeme: String, expected: Int) throws {
        #expect(try exact(lexeme).adjustedExponent == expected)
    }

    @Test func comparisonsAndIntegrality() throws {
        #expect(try exact("1.0") == exact("1"))
        #expect(try exact("-0") == exact("0.000"))
        #expect(try exact("1.0").hashValue == exact("1").hashValue)
        #expect(try exact("0.1") < exact("0.10000000000000000001"))
        #expect(try exact("-2") < exact("-1.5"))
        #expect(try exact("-1") < exact("0"))
        #expect(try exact("99") < exact("1e2"))
        #expect(try !(exact("1e2") < exact("100.0")))
        #expect(try exact("1e2").isInteger)
        #expect(try exact("2.000").isInteger)
        #expect(try !exact("2.5").isInteger)
        #expect(try exact("0.0").isInteger)
        #expect(try ExactDecimal(integer: -42) == exact("-4.2e1"))
        #expect(ExactDecimal("1.") == nil)
        #expect(ExactDecimal(".5") == nil)
        #expect(ExactDecimal("+1") == nil)
        #expect(ExactDecimal("1e") == nil)
    }

    @Test func integerLexemesAreUnbounded() throws {
        let digits = String(repeating: "9", count: 4300)
        let number = JSONNumber(lexeme: digits, doubleValue: .infinity, isIntegerLexeme: true)
        let value = try #require(ExactDecimal(number))
        #expect(value.isInteger)
        #expect(try exact("1e300") < value)
        #expect(ExactDecimal(digits) == nil)
    }
}

private func big(_ digits: String) -> BigUInt {
    BigUInt(validatedDigits: Array(digits.utf8))
}

private let remainderVectors: [(String, String, String, String)] = [
    (
        "100822733687530067347142487464583354857084364317963346487087318066703821653477167292962061" +
            "432427296543488000781947664593064872496122279262874096621987078058327662684953969658339987" +
            "910289238607510009342498414309189977376048971485164390791998525364707292301704363192039817" +
            "382070520092629989016706544134603551155986829771576946648732839199331503422148222506619832" +
            "89",
        "252387696717520043384079267871016850258341636147368451510215005227797942618292551447197083" +
            "7348506641825559641027727335473251945679998267891178004",
        "158249807401781514452797929888858011139949111482690469143718120971165055197058072202774838" +
            "9836969480499686651653496763732593341188237043106451085",
        "108708395211653798968972858864382787242252180806647094890998590455090633231184703295934137" +
            "1268884547297511492804568849855381808004770143790767764",
    ),
    (
        "128525305252104019373664021976361841794939748782626840512127905612896566354897009749873761" +
            "8827457893545870681",
        "904683537509074796061953582103838470407275209762",
        "661882523236046818599337356521995020279970175183",
        "390436647140308213963830716732565950446607321584",
    ),
    (
        "53913012733022067036153881180874686879043378608696519258067546498033434342879",
        "4919475768704900733835249498906244015901376770605998518857667004801793614289",
        "4718255045973059697801386191812246720029610902636534069490876450015498199989",
        "889112827654194969602565588522519616534076884690127731822216935552239701569",
    ),
    (
        "943677399448503226874352218605706009242651688169410345149252823668786729880870456964090246" +
            "627066575550816149788664276900904169849711377613043717126078902663907414055724186972063139" +
            "772802351202207334333325981812832241624243832761167327667806566815838746119069622152150074" +
            "634005278046475839490249130556988433322580842012677350090960674392338021939485075579120330" +
            "390532775718108776235593172477000942267761633834884977753584071556826539660872718810946533" +
            "963760963950925830004864197948184581329669355525478585891106409997068110557522262591350169" +
            "25654139317527275996641352983323230345656384884165884463107221",
        "13861589723121070955135856",
        "13768538357997585721060133",
        "194325869152415762043952",
    ),
    (
        "39614081257132168796771975171",
        "9903520314283042199192993793",
        "9903520314283042199192993792",
        "6726761111396193356481576085",
    ),
    (
        "2596069201709362459734969208012800",
        "604462909807314587353089",
        "604462909807310292516864",
        "536987669686026438690862",
    ),
]

struct BigUIntTests {
    @Test func remainderAndPowerMatchReference() {
        for (dividend, divisor, remainder, power) in remainderVectors {
            #expect(big(dividend) % big(divisor) == big(remainder))
            #expect(BigUInt.power(BigUInt(10), 977, modulus: big(divisor)) == big(power))
            #expect((big(dividend) * big(divisor)) % big(divisor) == BigUInt())
        }
    }
}
