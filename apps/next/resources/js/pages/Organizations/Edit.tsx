import { Head, Link, router, useForm } from '@inertiajs/react';
import type { FormEvent, ReactNode } from 'react';

type Contact = { id: number; name: string; city: string | null; phone: string | null };

type Organization = {
    id: number;
    name: string;
    email: string | null;
    phone: string | null;
    address: string | null;
    city: string | null;
    region: string | null;
    country: string | null;
    postal_code: string | null;
    deleted_at: string | null;
    contacts: Contact[];
};

type Props = { organization: Organization };

type OrganizationForm = Omit<Organization, 'id' | 'deleted_at' | 'contacts'>;

type TextField = Exclude<keyof OrganizationForm, 'country'>;

export default function Edit({ organization }: Props) {
    const form = useForm<OrganizationForm>(`OrganizationsEdit:${organization.id}`, {
        name: organization.name,
        email: organization.email,
        phone: organization.phone,
        address: organization.address,
        city: organization.city,
        region: organization.region,
        country: organization.country,
        postal_code: organization.postal_code,
    });

    function update(event: FormEvent) {
        event.preventDefault();
        form.put(`/organizations/${organization.id}`);
    }

    function destroy() {
        if (confirm('Are you sure you want to delete this organization?')) {
            router.delete(`/organizations/${organization.id}`);
        }
    }

    function restore() {
        if (confirm('Are you sure you want to restore this organization?')) {
            router.put(`/organizations/${organization.id}/restore`);
        }
    }

    function textInput(field: TextField, label: string) {
        return (
            <Field id={field} label={label} error={form.errors[field]}>
                <input
                    id={field}
                    type="text"
                    className="form-input"
                    value={form.data[field] ?? ''}
                    onChange={(event) => form.setData(field, event.target.value)}
                />
            </Field>
        );
    }

    return (
        <main>
            <Head title={form.data.name} />
            <h1 className="mb-8 text-3xl font-bold">
                <Link className="text-indigo-400 hover:text-indigo-600" href="/organizations">
                    Organizations
                </Link>
                <span className="font-medium text-indigo-400">/</span> {form.data.name}
            </h1>
            {organization.deleted_at && (
                <div className="mb-6 flex max-w-3xl items-center justify-between rounded-sm bg-yellow-400 p-4">
                    <div className="text-sm text-yellow-800">This organization has been deleted.</div>
                    <button
                        className="text-sm text-yellow-800 hover:underline"
                        tabIndex={-1}
                        type="button"
                        onClick={restore}
                    >
                        Restore
                    </button>
                </div>
            )}
            <div className="max-w-3xl overflow-hidden rounded-md bg-white shadow">
                <form onSubmit={update}>
                    <div className="-mr-6 -mb-8 flex flex-wrap p-8">
                        {textInput('name', 'Name')}
                        {textInput('email', 'Email')}
                        {textInput('phone', 'Phone')}
                        {textInput('address', 'Address')}
                        {textInput('city', 'City')}
                        {textInput('region', 'Province/State')}
                        <Field id="country" label="Country" error={form.errors.country}>
                            <select
                                id="country"
                                className="form-select"
                                value={form.data.country ?? ''}
                                onChange={(event) =>
                                    form.setData('country', event.target.value === '' ? null : event.target.value)
                                }
                            >
                                <option value="" />
                                <option value="CA">Canada</option>
                                <option value="US">United States</option>
                            </select>
                        </Field>
                        {textInput('postal_code', 'Postal code')}
                    </div>
                    <div className="flex items-center border-t border-gray-100 bg-gray-50 px-8 py-4">
                        {!organization.deleted_at && (
                            <button
                                className="text-red-600 hover:underline"
                                tabIndex={-1}
                                type="button"
                                onClick={destroy}
                            >
                                Delete Organization
                            </button>
                        )}
                        <button type="submit" className="btn-indigo ml-auto" disabled={form.processing}>
                            Update Organization
                        </button>
                    </div>
                </form>
            </div>
            <h2 className="mt-12 text-2xl font-bold">Contacts</h2>
            <div className="mt-6 overflow-x-auto rounded-sm bg-white shadow">
                <table className="w-full whitespace-nowrap">
                    <thead>
                        <tr className="text-left font-bold">
                            <th className="px-6 pt-6 pb-4">Name</th>
                            <th className="px-6 pt-6 pb-4">City</th>
                            <th className="px-6 pt-6 pb-4" colSpan={2}>
                                Phone
                            </th>
                        </tr>
                    </thead>
                    <tbody>
                        {organization.contacts.map((contact) => (
                            <tr key={contact.id} className="focus-within:bg-gray-100 hover:bg-gray-100">
                                <td className="border-t">
                                    <Link
                                        className="flex items-center px-6 py-4 focus:text-indigo-500"
                                        href={`/contacts/${contact.id}/edit`}
                                    >
                                        {contact.name}
                                    </Link>
                                </td>
                                <td className="border-t">
                                    <Link
                                        className="flex items-center px-6 py-4"
                                        href={`/contacts/${contact.id}/edit`}
                                        tabIndex={-1}
                                    >
                                        {contact.city}
                                    </Link>
                                </td>
                                <td className="border-t">
                                    <Link
                                        className="flex items-center px-6 py-4"
                                        href={`/contacts/${contact.id}/edit`}
                                        tabIndex={-1}
                                    >
                                        {contact.phone}
                                    </Link>
                                </td>
                                <td className="w-px border-t">
                                    <Link
                                        className="flex items-center px-4"
                                        href={`/contacts/${contact.id}/edit`}
                                        tabIndex={-1}
                                    >
                                        <svg
                                            aria-hidden="true"
                                            className="block h-6 w-6 fill-gray-400"
                                            viewBox="0 0 24 24"
                                        >
                                            <path d="m9 5 7 7-7 7 1.4 1.4L19 12l-8.6-8.4L9 5z" />
                                        </svg>
                                    </Link>
                                </td>
                            </tr>
                        ))}
                        {organization.contacts.length === 0 && (
                            <tr>
                                <td className="border-t px-6 py-4" colSpan={4}>
                                    No contacts found.
                                </td>
                            </tr>
                        )}
                    </tbody>
                </table>
            </div>
        </main>
    );
}

function Field({ id, label, error, children }: { id: string; label: string; error?: string; children: ReactNode }) {
    return (
        <div className="w-full pr-6 pb-8 lg:w-1/2">
            <label className="form-label" htmlFor={id}>
                {label}:
            </label>
            {children}
            {error && <div className="form-error">{error}</div>}
        </div>
    );
}
