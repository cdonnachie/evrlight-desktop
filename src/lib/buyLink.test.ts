import { describe, expect, it } from "vitest";
import { buyLink } from "./buyLink";

const SELLER = "fa58ba1ac4d03440523d8ec831b3b8b4187e13b0c72ed933834aa64d4c0010e2";

describe("buyLink", () => {
    it("names the asset and the seller and carries nothing else", () => {
        // The same string the Rust side builds; see the test beside buy_link().
        expect(buyLink("testnet", "EVRLIGHT_TEST", SELLER)).toBe(
            "https://evrmoreorg.github.io/EvrLight_buyer/?network=testnet&coin=EVRLIGHT_TEST" +
                `&seller_keys=${SELLER}&buyer_privkey=random`,
        );
    });

    it("escapes a unique asset's hash, which would otherwise cut the link short", () => {
        const link = buyLink("testnet", "EVRLIGHT_DEMO#EvrLight", SELLER);
        expect(link).toContain("coin=EVRLIGHT_DEMO%23EvrLight");
        expect(link).not.toContain("#");
    });

    it("has no link for a private chain or a malformed identity", () => {
        expect(buyLink("regtest", "EVRLIGHT_TEST", SELLER)).toBeNull();
        expect(buyLink("testnet", "EVRLIGHT_TEST", "nope")).toBeNull();
        expect(buyLink("testnet", "EVRLIGHT_TEST", SELLER.toUpperCase())).toBeNull();
    });
});
